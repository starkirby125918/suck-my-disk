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
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(&dir).map_err(msg)?;
    for p in dir.ancestors() {
        let m = fs::symlink_metadata(p).map_err(msg)?;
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

fn version(conn: &Connection) -> Result<i64, String> {
    let v = conn
        .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map_err(msg)?;
    if !(0..=2).contains(&v) {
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
    for (name, ddl) in INITIAL.iter().chain(RECOVERY) {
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
        tx.execute_batch("PRAGMA user_version=2").map_err(msg)?;
    }
    verify_schema(&tx)?;
    tx.commit().map_err(msg)
}

pub(crate) fn db() -> Result<Connection, String> {
    let dir = state()?;
    let file = dir.join("smd.sqlite");
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let p = dir.join(format!("smd.sqlite{suffix}"));
        if let Ok(m) = fs::symlink_metadata(p) {
            if !m.is_file() || redirected(&m) {
                return Err("Unsafe database / 数据库路径不安全".into());
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if m.nlink() != 1 {
                    return Err("Shared state file / 状态文件存在硬链接".into());
                }
            }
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
    if existing < 2 {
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

#[cfg(windows)]
type RawPath = Vec<u16>;
#[cfg(unix)]
type RawPath = Vec<u8>;
fn encode(p: &Path) -> RawPath {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        p.as_os_str().encode_wide().collect()
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        p.as_os_str().as_bytes().to_vec()
    }
}
fn decode(p: RawPath) -> PathBuf {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&p).into()
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(p).into()
    }
}
#[derive(Serialize, Deserialize)]
struct StoredNode(RawPath, bool, u64, u64, i64, u128, u64, bool);
#[derive(Serialize, Deserialize)]
struct Cache {
    version: String,
    summary: Summary,
    entries: Vec<StoredNode>,
    total: u64,
    free: u64,
    volume: String,
    report: Option<(Report, Options, String)>,
}
fn put(index: &Index, report: Option<(&Report, Options, &str)>, key: &str) -> Result<(), String> {
    let entries = index
        .entries
        .iter()
        .map(|n| {
            StoredNode(
                encode(n.path.strip_prefix(&index.root).expect("native child")),
                n.is_dir,
                n.bytes,
                n.logical,
                n.modified,
                n.id,
                n.links,
                n.incomplete,
            )
        })
        .collect();
    let snapshot = Cache {
        version: env!("CARGO_PKG_VERSION").into(),
        summary: index.summary,
        entries,
        total: index.volume_total,
        free: index.volume_free,
        volume: index.volume_id.clone(),
        report: report.map(|(r, o, g)| (r.clone(), o, g.into())),
    };
    let data = serde_json::to_vec(&snapshot).map_err(msg)?;
    let mut conn = db()?;
    let tx = conn
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(msg)?;
    tx.execute(
        "INSERT OR REPLACE INTO snapshots VALUES(?1,?2,?3,?4)",
        params![key, now(), digest(&data), data],
    )
    .map_err(msg)?;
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
        tx.execute(
            "INSERT OR REPLACE INTO history VALUES(?1,?2,?3)",
            params![key, h.day, serde_json::to_string(&h).map_err(msg)?],
        )
        .map_err(msg)?;
    }
    tx.commit().map_err(msg)
}

pub fn save_scan(index: &Index) -> Result<(), String> {
    let _lock = lock(&index.volume_id)?;
    put(index, None, &scope(&index.root)?)
}

type Stored = (Index, Option<(Report, Options, String)>);
fn cached(root: &Path) -> Result<Option<Stored>, String> {
    let key = scope(root)?;
    let root = std::path::absolute(root).map_err(msg)?;
    let row: Option<(i64, String, Vec<u8>)> = db()?
        .query_row(
            "SELECT stamp,checksum,data FROM snapshots WHERE scope=?1",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(msg)?;
    let Some((stamp, hash, data)) = row else {
        return Ok(None);
    };
    if !(0..3600).contains(&now().saturating_sub(stamp)) || digest(&data) != hash {
        return Ok(None);
    }
    let Ok(cache) = serde_json::from_slice::<Cache>(&data) else {
        return Ok(None);
    };
    if cache.version != env!("CARGO_PKG_VERSION")
        || cache.volume != smd_platform::fingerprint(&root).map_err(msg)?.0
    {
        return Ok(None);
    }
    let mut entries = Vec::<Node>::with_capacity(cache.entries.len());
    for StoredNode(raw, is_dir, bytes, logical, modified, id, links, incomplete) in cache.entries {
        let rel = decode(raw);
        if rel.as_os_str().is_empty()
            || rel
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_)))
        {
            return Ok(None);
        }
        let path = root.join(rel);
        if entries.last().is_some_and(|n| n.path >= path) {
            return Ok(None);
        }
        entries.push(Node {
            path,
            is_dir,
            bytes,
            logical,
            modified,
            id,
            links,
            incomplete,
        });
    }
    Ok(Some((
        Index {
            root,
            summary: cache.summary,
            entries,
            volume_total: cache.total,
            volume_free: cache.free,
            volume_id: cache.volume,
        },
        cache.report,
    )))
}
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
    let root = &previous.index.root;
    let (volume, _) = smd_platform::fingerprint(root).map_err(msg)?;
    let _lock = lock(&volume)?;
    let key = scope(root)?;
    let options = &previous.options;
    let up_to_date = volume == previous.index.volume_id
        && !dirty.is_empty()
        && load(root, options)?.is_some_and(|s| s.generation == previous.generation);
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
    put(
        &scan.index,
        Some((&scan.report, *options, &scan.generation)),
        &key,
    )?;
    Ok(scan)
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
    let (volume, _) = smd_platform::fingerprint(root).map_err(msg)?;
    let _lock = lock(&volume)?;
    let key = scope(root)?;
    let index =
        smd_platform::index_with_progress(root, options.threads, cancel, progress).map_err(msg)?;
    let scan = from_index(index, options, cancel)?;
    if key != scope(root)? || volume != scan.index.volume_id {
        return Err("Root changed / 扫描根已变化".into());
    }
    put(
        &scan.index,
        Some((&scan.report, *options, &scan.generation)),
        &key,
    )?;
    Ok(scan)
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
    list("SELECT data FROM history WHERE scope=?1 ORDER BY day", root)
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
