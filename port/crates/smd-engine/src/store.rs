//! Each volume + native root gets an independent, disposable snapshot. History
//! and audit records survive invalidation. Never execute serialized actions.
use crate::model::*;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use smd_core::{Index, Node, Summary};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use time::OffsetDateTime;

pub(crate) fn msg(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub(crate) fn now() -> i64 {
    OffsetDateTime::now_utc().unix_timestamp()
}
pub(crate) fn digest(bytes: impl AsRef<[u8]>) -> String {
    use std::fmt::Write;
    let mut encoded = String::with_capacity(64);
    for byte in Sha256::digest(bytes.as_ref()) {
        write!(encoded, "{byte:02x}").unwrap();
    }
    encoded
}

pub(crate) fn state() -> Result<PathBuf, String> {
    let dir = if let Some(v) = std::env::var_os("SMD_HOME") {
        #[cfg(windows)]
        if smd_platform::elevated().map_err(msg)? {
            return Err("Unset SMD_HOME before running as administrator / 管理员模式请先取消 SMD_HOME 自定义路径".into());
        }
        let p = PathBuf::from(v);
        if !p.is_absolute() {
            return Err("SMD_HOME must be absolute / 需要绝对路径".into());
        }
        p
    } else {
        let base = directories::BaseDirs::new().ok_or("Missing home / 无主目录")?;
        base.state_dir()
            .unwrap_or(base.data_local_dir())
            .join("smd-port")
    };
    if dir.parent().is_none()
        || dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("Unsafe state directory / 状态目录不安全".into());
    }
    #[cfg(windows)]
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        builder
    };
    // Never create a missing child below an already redirected ancestor.
    for p in dir.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let m = match fs::symlink_metadata(p) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => match builder.create(p) {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(msg(e)),
                _ => fs::symlink_metadata(p).map_err(msg)?,
            },
            Err(e) => return Err(msg(e)),
        };
        if !m.is_dir() || redirected(&m) {
            return Err("Unsafe state path / 状态目录含重定向".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = fs::metadata(&dir).map_err(msg)?;
        // SAFETY: geteuid has no preconditions.
        if m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o022 != 0 {
            return Err("State directory must be private / 状态目录权限不安全".into());
        }
    }
    Ok(dir)
}

fn redirected(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(unix)]
    {
        meta.is_symlink()
    }
}

const INITIAL: &[(&str, &str)] = &[
    (
        "snapshots",
        "CREATE TABLE snapshots(scope TEXT PRIMARY KEY, stamp INTEGER NOT NULL, checksum TEXT NOT NULL, data BLOB NOT NULL)",
    ),
    (
        "history",
        "CREATE TABLE history(scope TEXT NOT NULL, day TEXT NOT NULL, data TEXT NOT NULL, PRIMARY KEY(scope,day))",
    ),
    (
        "plans",
        "CREATE TABLE plans(id TEXT PRIMARY KEY,scope TEXT NOT NULL,expires INTEGER NOT NULL,body TEXT NOT NULL)",
    ),
    (
        "journal",
        "CREATE TABLE journal(seq INTEGER PRIMARY KEY, scope TEXT NOT NULL, data TEXT NOT NULL)",
    ),
    (
        "journal_scope",
        "CREATE INDEX journal_scope ON journal(scope,seq)",
    ),
];
const RECOVERY: &[(&str, &str)] = &[
    (
        "recent",
        "CREATE TABLE recent(seq INTEGER PRIMARY KEY, path TEXT NOT NULL UNIQUE, scope TEXT NOT NULL)",
    ),
    (
        "recoveries",
        "CREATE TABLE recoveries(id TEXT PRIMARY KEY, scope TEXT NOT NULL, seq INTEGER NOT NULL, receipt TEXT NOT NULL, restored INTEGER NOT NULL DEFAULT 0 CHECK(restored IN (0,1)))",
    ),
    (
        "recovery_scope",
        "CREATE INDEX recovery_scope ON recoveries(scope,seq)",
    ),
];

const PARTS: &[(&str, &str)] = &[(
    "scan_parts",
    "CREATE TABLE scan_parts(scope TEXT NOT NULL, slot TEXT NOT NULL, part INTEGER NOT NULL CHECK(part>=0), data BLOB NOT NULL, PRIMARY KEY(scope,slot,part))",
)];

fn version(conn: &Connection) -> Result<i64, String> {
    let v = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map_err(msg)?;
    if !(0..=3).contains(&v) {
        return Err("Unsupported state version / 数据库版本不兼容".into());
    }
    Ok(v)
}

fn verify_schema(conn: &Connection) -> Result<(), String> {
    // Only our own unmodified schema is supported. Check constraints as
    // well as column names before a user file can move to the Trash.
    let normalize = |s: &str| {
        s.split_ascii_whitespace()
            .collect::<String>()
            .to_ascii_lowercase()
    };
    let mut schema = conn
        .prepare("SELECT sql FROM sqlite_schema WHERE name=?1 AND type IN ('table','index')")
        .map_err(msg)?;
    for (name, ddl) in INITIAL.iter().chain(RECOVERY).chain(PARTS) {
        let actual: String = schema.query_row([name], |row| row.get(0)).map_err(msg)?;
        if normalize(&actual) != normalize(ddl) {
            return Err(format!(
                "Unexpected state schema / 本地数据库结构异常 ({name})"
            ));
        }
    }
    let trigger: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE type='trigger')",
            [],
            |row| row.get(0),
        )
        .map_err(msg)?;
    if trigger {
        return Err("Unexpected state trigger / 本地数据库含未知触发器".into());
    }
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<(), String> {
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(msg)?;
    let v = version(&tx)?;
    if v == 0 {
        for (_, ddl) in INITIAL {
            tx.execute(ddl, []).map_err(msg)?;
        }
    }
    if v < 2 {
        for (_, ddl) in RECOVERY {
            tx.execute(ddl, []).map_err(msg)?;
        }
    }
    if v < 3 {
        for (_, ddl) in PARTS {
            tx.execute(ddl, []).map_err(msg)?;
        }
        tx.execute_batch("PRAGMA user_version=3").map_err(msg)?;
    }
    verify_schema(&tx)?;
    tx.commit().map_err(msg)
}

pub(crate) fn db() -> Result<Connection, String> {
    let dir = state()?;
    let file = dir.join("smd.sqlite");
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = dir.join(format!("smd.sqlite{suffix}"));
        match fs::symlink_metadata(&p) {
            Ok(m) => {
                if !m.is_file() || redirected(&m) {
                    return Err("Unsafe database / 数据库路径不安全".into());
                }
                #[cfg(windows)]
                smd_platform::verify_state_file(&p).map_err(msg)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if m.nlink() != 1 {
                        return Err("Shared state file / 状态文件存在硬链接".into());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(e) => return Err(msg(e)),
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        if !file.try_exists().map_err(msg)? {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)
            {
                Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => return Err(msg(e)),
                _ => (),
            }
        }
    }
    let mut conn = Connection::open_with_flags(
        file,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_CREATE
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(msg)?;
    conn.busy_timeout(Duration::from_secs(3)).map_err(msg)?;
    conn.execute_batch("PRAGMA trusted_schema=OFF;")
        .map_err(msg)?;
    let existing = version(&conn)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;")
        .map_err(msg)?;
    if existing < 3 {
        migrate(&mut conn)?;
    } else {
        verify_schema(&conn)?;
    }
    Ok(conn)
}

// The OS lock is independent of SMD_HOME. A process crash releases the lock.
pub(crate) fn lock(volume: &str) -> Result<fs::File, String> {
    let dir = directories::BaseDirs::new()
        .ok_or("No user directory")?
        .runtime_dir()
        .map(Path::to_path_buf)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    #[cfg(unix)]
    // SAFETY: geteuid has no preconditions.
    let user = unsafe { libc::geteuid() };
    #[cfg(windows)]
    let user = 0;
    let path = dir.join(format!("smd-{user}-{}.lock", digest(volume)));
    let mut opt = fs::OpenOptions::new();
    opt.create(true).truncate(false).write(true).read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opt.mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = opt.open(path).map_err(msg)?;
    if !file.metadata().map_err(msg)?.is_file() {
        return Err("Invalid lock".into());
    }
    file.try_lock().map_err(|_| "Volume busy / 此卷正在操作")?;
    Ok(file)
}

pub(crate) fn scope(root: &Path) -> Result<String, String> {
    let path = std::path::absolute(root).map_err(msg)?;
    let (volume, id) = smd_platform::fingerprint(&path).map_err(msg)?;
    let mut k = format!("{volume}:{id:032x}:").into_bytes();
    k.extend_from_slice(path.as_os_str().as_encoded_bytes());
    Ok(digest(k))
}

mod parts;
mod snapshot;
pub(crate) use snapshot::matches_generation;

pub(crate) fn invalidate(tx: &rusqlite::Transaction<'_>, key: &str) -> Result<(), String> {
    parts::remove(tx, key, "")?;
    tx.execute("DELETE FROM snapshots WHERE scope=?1", [key])
        .map_err(msg)?;
    Ok(())
}

fn put(
    index: &Index,
    report: Option<(&Report, Options, &str)>,
    key: &str,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let mut conn = db()?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(msg)?;
    snapshot::save(&tx, key, index, report, cancel)?;
    tx.execute("DELETE FROM plans WHERE expires<=?1", [now()])
        .map_err(msg)?;
    if let Some((r, _, _)) = report
        && index.summary.errors == 0
    {
        let mut h = History {
            day: r.created_at[..10].into(),
            used: r.volume_total.saturating_sub(r.volume_free),
            free: r.volume_free,
            scanned: r.scanned,
            categories: Default::default(),
            things: vec![],
        };
        for t in &r.things {
            let entry = h.categories.entry(t.kind.clone()).or_default();
            *entry = entry.saturating_add(t.bytes);
            h.things.push(HistoricThing {
                id: t.id.clone(),
                title: t.title.clone(),
                kind: t.kind.clone(),
                bytes: t.bytes,
            });
        }
        let payload = parts::store(&tx, key, &h.day, cancel, |out| {
            serde_json::to_writer(out, &h)?;
            Ok(())
        })?;
        tx.execute(
            "INSERT OR REPLACE INTO history VALUES(?1,?2,?3)",
            params![
                key,
                h.day,
                format!("parts:{}", serde_json::to_string(&payload).map_err(msg)?)
            ],
        )
        .map_err(msg)?;
    }
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled / 已取消".into());
    }
    tx.commit().map_err(msg)
}

pub fn save_scan(index: &Index) -> Result<(), String> {
    save_scan_with_cancel(index, &AtomicBool::new(false))
}

pub fn save_scan_with_cancel(index: &Index, cancel: &AtomicBool) -> Result<(), String> {
    let _lock = lock(&index.volume_id)?;
    put(index, None, &scope(&index.root)?, cancel)
}

type Stored = (Index, Option<(Report, Options, String)>);
use snapshot::cached;
pub fn load_scan(root: &Path) -> Result<Option<Index>, String> {
    Ok(cached(root)?.map(|(i, _)| i))
}
pub fn load(root: &Path, options: &Options) -> Result<Option<Snapshot>, String> {
    let Some((index, Some((report, saved, generation)))) = cached(root)? else {
        return Ok(None);
    };
    if saved.days != options.days || saved.zh != options.zh || saved.external != options.external {
        return Ok(None);
    }
    Ok(Some(Snapshot {
        report,
        index,
        options: saved,
        generation,
    }))
}

pub(crate) fn fresh(
    root: &Path,
    options: &Options,
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    let index = smd_platform::index(root, options.threads, cancel).map_err(msg)?;
    from_index(index, options, cancel)
}

fn from_index(index: Index, options: &Options, cancel: &AtomicBool) -> Result<Snapshot, String> {
    let mut things =
        crate::recognize::recognize(&index, options.days, options.zh, options.external);
    crate::executor::guard_defaults(&mut things, options.zh);
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled / 已取消".into());
    }
    let report = Report {
        created_at: iso_time(now()),
        volume_total: index.volume_total,
        volume_free: index.volume_free,
        scanned: index.summary.allocated_bytes,
        language: Some(if options.zh { "zh" } else { "en" }.into()),
        things,
    };
    Ok(Snapshot {
        report,
        index,
        options: *options,
        generation: uuid::Uuid::new_v4().to_string(),
    })
}
/// Only patch a generation still current for this root. Another process may
/// have refreshed or cleaned the volume while the desktop was idle.
pub fn refresh(
    previous: &Snapshot,
    dirty: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<Snapshot, String> {
    let (scan, fault) = refresh_for_display(previous, dirty, cancel)?;
    if let Some(e) = fault {
        return Err(e);
    }
    Ok(scan)
}

pub fn refresh_for_display(
    previous: &Snapshot,
    dirty: &[PathBuf],
    cancel: &AtomicBool,
) -> Result<(Snapshot, Option<String>), String> {
    let root = &previous.index.root;
    let (volume, _) = smd_platform::fingerprint(root).map_err(msg)?;
    let _lock = lock(&volume)?;
    let key = scope(root)?;
    let options = &previous.options;
    let up_to_date = volume == previous.index.volume_id
        && !dirty.is_empty()
        // Unavailable state cannot prove a patch is valid. Rebuild in full,
        // and let publish report a read-only result if storage is still down.
        && matches_generation(root, options, &previous.generation).unwrap_or(false);
    let scan = if up_to_date {
        let tree = smd_platform::refresh::patch(&previous.index, dirty, options.threads, cancel)
            .map_err(msg)?;
        from_index(tree, options, cancel)?
    } else {
        fresh(root, options, cancel)?
    };
    if key != scope(root)? || scan.index.volume_id != volume {
        return Err("Root changed / 扫描根已变化".into());
    }
    publish(scan, &key, cancel)
}
pub fn inspect(root: &Path, options: &Options, cancel: &AtomicBool) -> Result<Snapshot, String> {
    inspect_with_progress(root, options, cancel, &|_| {})
}

pub fn inspect_with_progress(
    root: &Path,
    options: &Options,
    cancel: &AtomicBool,
    progress: &dyn Fn(&Summary),
) -> Result<Snapshot, String> {
    let (scan, fault) = inspect_for_display(root, options, cancel, progress)?;
    if let Some(e) = fault {
        return Err(e);
    }
    Ok(scan)
}

/// Desktop may display an unsaved result. Its fresh generation never matches
/// the database, so it cannot authorize a preview or other operation.
pub fn inspect_for_display(
    root: &Path,
    options: &Options,
    cancel: &AtomicBool,
    progress: &dyn Fn(&Summary),
) -> Result<(Snapshot, Option<String>), String> {
    let (volume, _) = smd_platform::fingerprint(root).map_err(msg)?;
    let _lock = lock(&volume)?;
    let key = scope(root)?;
    let index =
        smd_platform::index_with_progress(root, options.threads, cancel, progress).map_err(msg)?;
    let scan = from_index(index, options, cancel)?;
    if key != scope(root)? || volume != scan.index.volume_id {
        return Err("Root changed / 扫描根已变化".into());
    }
    publish(scan, &key, cancel)
}

fn publish(
    scan: Snapshot,
    key: &str,
    cancel: &AtomicBool,
) -> Result<(Snapshot, Option<String>), String> {
    let fault = put(
        &scan.index,
        Some((&scan.report, scan.options, &scan.generation)),
        key,
        cancel,
    )
    .err()
    .map(|e| format!("Could not save scan / 无法保存扫描结果 · {e}"));
    if cancel.load(Ordering::Relaxed) {
        return Err("Cancelled / 已取消".into());
    }
    Ok((scan, fault))
}

fn list<T: serde::de::DeserializeOwned>(sql: &str, root: &Path) -> Result<Vec<T>, String> {
    let key = scope(root)?;
    let conn = db()?;
    let mut stmt = conn.prepare(sql).map_err(msg)?;
    let rows = stmt
        .query_map([key], |row| row.get::<_, String>(0))
        .map_err(msg)?;
    rows.map(|s| serde_json::from_str(&s.map_err(msg)?).map_err(msg))
        .collect()
}
pub fn history(root: &Path) -> Result<Vec<History>, String> {
    let key = scope(root)?;
    let mut conn = db()?;
    let tx = conn.transaction().map_err(msg)?;
    let mut stmt = tx
        .prepare("SELECT day,data FROM history WHERE scope=?1 ORDER BY day")
        .map_err(msg)?;
    let rows = stmt
        .query_map([&key], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .map_err(msg)?;
    rows.map(|r| {
        let (day, data) = r.map_err(msg)?;
        let Some(header) = data.strip_prefix("parts:") else {
            // Historic JSON rows from before the additive migration.
            return serde_json::from_str(&data).map_err(msg);
        };
        let payload: parts::Payload = serde_json::from_str(header).map_err(msg)?;
        let row: History =
            payload.load(&tx, &key, &day, |input| Ok(serde_json::from_reader(input)?))?;
        if row.day != day {
            return Err("Invalid history date / 历史记录日期异常".into());
        }
        Ok(row)
    })
    .collect()
}
pub fn journal(root: &Path) -> Result<Vec<Outcome>, String> {
    list(
        "SELECT data FROM journal WHERE scope=?1 ORDER BY seq DESC LIMIT 500",
        root,
    )
}

/// Only explicit GUI selections are remembered. Never probe removable or
/// network locations just to populate a welcome screen.
pub fn recent_roots() -> Result<Vec<PathBuf>, String> {
    let conn = db()?;
    let mut stmt = conn
        .prepare("SELECT path FROM recent ORDER BY seq DESC LIMIT 8")
        .map_err(msg)?;
    let rows = stmt.query_map([], |r| r.get::<_, String>(0)).map_err(msg)?;
    rows.map(|r| r.map(PathBuf::from).map_err(msg)).collect()
}

pub fn remember_root(root: &Path) -> Result<(), String> {
    let path = std::path::absolute(root).map_err(msg)?;
    let name = path
        .to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or("Invalid recent path")?;
    let key = scope(&path)?;
    let mut conn = db()?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(msg)?;
    tx.execute("DELETE FROM recent WHERE scope=?1", [&key])
        .map_err(msg)?;
    tx.execute(
        "INSERT OR REPLACE INTO recent(path,scope) VALUES(?1,?2)",
        params![name, key],
    )
    .map_err(msg)?;
    tx.execute(
        "DELETE FROM recent WHERE seq NOT IN (SELECT seq FROM recent ORDER BY seq DESC LIMIT 8)",
        [],
    )
    .map_err(msg)?;
    tx.commit().map_err(msg)
}

pub fn verify_recent_root(root: &Path) -> Result<(), String> {
    let expected: String = db()?
        .query_row(
            "SELECT scope FROM recent WHERE path=?1",
            [root.to_str().ok_or("Invalid recent path")?],
            |r| r.get(0),
        )
        .map_err(msg)?;
    if expected != scope(root)? {
        return Err("Folder replaced. Select it again / 目录已替换，请重新选择".into());
    }
    Ok(())
}

pub fn clear_recent_roots() -> Result<(), String> {
    db()?.execute("DELETE FROM recent", []).map_err(msg)?;
    Ok(())
}
