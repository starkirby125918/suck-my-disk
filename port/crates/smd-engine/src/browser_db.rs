//! A browser database can be changed only by replaying a fixed, freshly
//! recognized operation. No input-supplied SQL ever reaches SQLite.
use crate::model::{Action, Item, Tier};
use rusqlite::{Connection, OpenFlags, config::DbConfig};
use smd_core::{Index, Node};
use std::path::Path;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::{fs, io, time::Duration};

// A raw read followed by close() in another thread could release this
// process's POSIX locks. Serialize all metadata snapshots with writes.
pub(crate) static DB_GATE: Mutex<()> = Mutex::new(());

fn entry<'a>(index: &'a Index, path: &Path) -> Result<&'a Node, String> {
    index
        .entries
        .binary_search_by(|n| n.path.as_path().cmp(path))
        .map(|i| &index.entries[i])
        .map_err(|_| "Missing database or ancestor in scan".to_owned())
}

fn identity(index: &Index, node: &Node) -> Result<(), String> {
    for dir in node
        .path
        .ancestors()
        .skip(1)
        .take_while(|p| *p != index.root)
    {
        let parent = entry(index, dir)?;
        if !parent.is_dir
            || smd_platform::fingerprint(dir).ok() != Some((index.volume_id.clone(), parent.id))
        {
            return Err("Browser profile moved or redirected".into());
        }
    }
    let meta = fs::symlink_metadata(&node.path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() != node.logical {
        return Err("Database type or size changed".into());
    }
    // Never open another fd to the DB during a POSIX transaction.
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if u128::from(meta.ino()) != node.id || meta.nlink() != 1 || meta.mtime() != node.modified {
            return Err("Database identity or modification time changed".into());
        }
    }
    #[cfg(windows)]
    if smd_platform::fingerprint(&node.path).ok() != Some((index.volume_id.clone(), node.id)) {
        return Err("Database identity changed".into());
    }
    Ok(())
}

fn no_sidecars(path: &Path) -> Result<(), String> {
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut filename = path.as_os_str().to_os_string();
        filename.push(suffix);
        match fs::symlink_metadata(&filename) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            _ => return Err("Browser database is in use or needs journal recovery".into()),
        }
    }
    Ok(())
}

fn check_schema(db: &Connection) -> Result<(), String> {
    let invalid: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema
         WHERE type IN ('view','trigger') OR (type='table' AND rootpage<=0))",
            [],
            |row| row.get(0),
        )
        .map_err(sqlite_error)?;
    let keys: bool = db
        .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    if invalid || !keys {
        return Err("Unexpected browser schema".into());
    }
    // quick_check does not check referential integrity. Even a valid CASCADE
    // could change an unrelated table, so reject such schemas before mutation.
    let linked: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM sqlite_schema AS m, pragma_foreign_key_list(m.name) AS f
        WHERE m.type='table' AND (f.on_delete NOT IN ('RESTRICT','NO ACTION')
        OR f.on_update NOT IN ('RESTRICT','NO ACTION')))",
            [],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    let broken: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_foreign_key_check)",
            [],
            |r| r.get(0),
        )
        .map_err(sqlite_error)?;
    if linked || broken {
        return Err("Unverified foreign key relationships".into());
    }
    let check: String = db
        .query_row("PRAGMA quick_check(1)", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    if check != "ok" {
        return Err("Database integrity check failed".into());
    }
    Ok(())
}

const UNKNOWN: &str = "Unrecognized browser database layout";

// A known version alone cannot authorize an operation. This is a narrow
// structural allowlist, not a claim that every profile at a given version
// has this layout. In particular, layouts with extra linked tables are left
// to the browser's own history manager.
type Layout = &'static [(&'static str, &'static str)];
const CHROME: Layout = &[
    ("meta", "key:t value:t"),
    ("urls", "id:i url:t visit_count:i last_visit_time:i"),
    ("visits", "id:i url:i visit_time:i"),
    ("keyword_search_terms", "url_id:i term:t"),
    ("downloads", "id:i target_path:t start_time:i"),
    ("downloads_url_chains", "id:i chain_index:i url:t"),
    ("history_sync_metadata", "id:i"),
];
const CHROME_FORMS: Layout = &[
    ("meta", "key:t value:t"),
    ("autocomplete", "name:t value:t count:i"),
    ("autofill", "name:t value:t count:i"),
    ("credit_cards", "id:i"),
    ("keywords", "id:i"),
];
const CHROME_COOKIES: Layout = &[
    ("meta", "key:t value:t"),
    (
        "cookies",
        "creation_utc:i host_key:t top_frame_site_key:t name:t value:t encrypted_value:b path:t expires_utc:i is_secure:i is_httponly:i last_access_utc:i has_expires:i is_persistent:i priority:i samesite:i source_scheme:i source_port:i last_update_utc:i source_type:i has_cross_site_ancestor:i",
    ),
];
const GECKO: Layout = &[
    (
        "moz_places",
        "id:i url:t visit_count:i last_visit_date:i foreign_count:i",
    ),
    ("moz_historyvisits", "id:i place_id:i visit_date:i"),
    ("moz_bookmarks", "id:i fk:i title:t"),
];
const GECKO_COOKIES: Layout = &[(
    "moz_cookies",
    "id:i originAttributes:t name:t value:t host:t path:t expiry:i lastAccessed:i creationTime:i isSecure:i isHttpOnly:i inBrowserElement:i sameSite:i schemeMap:i isPartitionedAttributeSet:i",
)];
const GECKO_FORMS: Layout = &[(
    "moz_formhistory",
    "id:i fieldname:t value:t timesUsed:i firstUsed:i lastUsed:i guid:t",
)];

fn layout(db: &Connection, expected: Layout) -> Result<(), String> {
    let mut tables = db
        .prepare("SELECT name FROM sqlite_schema WHERE type='table'")
        .map_err(sqlite_error)?;
    let mut matched = 0;
    let mut columns = db
        .prepare("SELECT name,upper(type),hidden FROM pragma_table_xinfo(?1) ORDER BY cid")
        .map_err(sqlite_error)?;
    for table in tables
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(sqlite_error)?
    {
        let name = table.map_err(sqlite_error)?;
        if matches!(
            name.as_str(),
            "sqlite_sequence" | "sqlite_stat1" | "sqlite_stat4"
        ) {
            continue;
        }
        let mut spec = if name == "moz_meta" && !expected.iter().any(|(name, _)| *name == "meta") {
            "key:t value:t"
        } else {
            let (_, definition) = expected
                .iter()
                .find(|(table, _)| name == *table)
                .ok_or(UNKNOWN)?;
            matched += 1;
            *definition
        }
        .split_ascii_whitespace();
        let mut rows = columns.query([&name]).map_err(sqlite_error)?;
        while let Some(row) = rows.next().map_err(sqlite_error)? {
            let (label, ty) = spec.next().and_then(|s| s.split_once(':')).ok_or(UNKNOWN)?;
            let actual = row.get::<_, String>(0).map_err(sqlite_error)?;
            let declared = row.get::<_, String>(1).map_err(sqlite_error)?;
            if label != actual
                || row.get::<_, i64>(2).map_err(sqlite_error)? != 0
                || !matches!(
                    (ty, declared.as_str()),
                    ("t", "TEXT" | "LONGVARCHAR" | "VARCHAR") | ("i", "INTEGER") | ("b", "BLOB")
                )
            {
                return Err(UNKNOWN.into());
            }
        }
        if spec.next().is_some() {
            return Err(UNKNOWN.into());
        }
    }
    if matched != expected.len() {
        return Err(UNKNOWN.into());
    }
    Ok(())
}

pub(crate) fn verified_count(db: &Connection, kind: &str) -> Result<u64, String> {
    check_schema(db)?;
    let (schema, version, query) = match kind {
        "chromium_history" => (
            CHROME,
            70,
            "SELECT COUNT(*) FROM urls WHERE visit_count > 0",
        ),
        "chromium_downloads" => (
            CHROME,
            70,
            "SELECT COUNT(*) FROM downloads WHERE start_time > 0",
        ),
        "chromium_cookies" => (
            CHROME_COOKIES,
            24,
            "SELECT COUNT(*) FROM cookies WHERE creation_utc > 0 AND length(host_key) > 0",
        ),
        "chromium_forms" => (
            CHROME_FORMS,
            163,
            "SELECT (SELECT COUNT(*) FROM autocomplete WHERE count > 0 AND length(name) > 0) + (SELECT COUNT(*) FROM autofill WHERE count > 0 AND length(name) > 0)",
        ),
        "gecko_history" => (
            GECKO,
            82,
            "SELECT COUNT(*) FROM moz_places WHERE visit_count>0",
        ),
        "gecko_cookies" => (
            GECKO_COOKIES,
            16,
            "SELECT COUNT(*) FROM moz_cookies WHERE creationTime > 0 AND length(host) > 0",
        ),
        "gecko_forms" => (
            GECKO_FORMS,
            5,
            "SELECT COUNT(*) FROM moz_formhistory WHERE timesUsed > 0 AND length(fieldname) > 0",
        ),
        _ => return Err(UNKNOWN.into()),
    };
    layout(db, schema)?;
    let version: i64 = version;
    if kind.starts_with("chromium_") {
        let valid:bool=db.query_row(
            "SELECT COUNT(*) = 1 AND MIN(CAST(value AS TEXT)) = ?1 FROM meta WHERE key='version'",
            [version.to_string()],|r|r.get(0)).map_err(sqlite_error)?;
        if !valid {
            return Err(UNKNOWN.into());
        }
    } else {
        let value: i64 = db
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .map_err(sqlite_error)?;
        if value != version {
            return Err(UNKNOWN.into());
        }
    }
    let count: i64 = db
        .query_row(query, [], |r| r.get(0))
        .map_err(sqlite_error)?;
    u64::try_from(count).map_err(|_| UNKNOWN.into())
}

fn sqlite_error(e: rusqlite::Error) -> String {
    match e.sqlite_error_code() {
        Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
            "Browser database in use".into()
        }
        _ => "SQLite rejected the operation. Check the database schema and permissions.".into(),
    }
}

fn checked(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Cancelled".into())
    } else {
        Ok(())
    }
}

pub(crate) fn erase(
    index: &Index,
    item: &Item,
    db: &str,
    sql: &[String],
    cancel: &AtomicBool,
) -> Result<String, String> {
    checked(cancel)?;
    let path = Path::new(db);
    let node = entry(index, path)?;
    if node.is_dir
        || node.incomplete
        || node.links != 1
        || !path.starts_with(&index.root)
        || !path.is_absolute()
        || crate::guard::denied(path)
        || crate::guard::git_tracked(path)
        || item.preselected
        || item.tier != Tier::Erase
    {
        return Err("Unverified browser database".into());
    }
    // Re-derive the schema and statements from the known profile location.
    // Never infer browser ownership from a filename alone.
    let current = crate::recognize::verified_browser_item(index, &item.id)
        .ok_or("Profile changed. Scan again.")?;
    if current.action != item.action
        || current.tier != Tier::Erase
        || current.path != item.path
        || current.app != item.app
        || current.records != item.records
        || current.target != item.target
        || current.records.is_none()
    {
        return Err("Browser selection changed. Scan again.".into());
    }
    let Action::Erase {
        db: target,
        sql: template,
    } = current.action
    else {
        return Err("Expected record cleanup".into());
    };
    if target != db || template != sql || template.is_empty() {
        return Err("Untrusted database or statements".into());
    }
    let kind = item
        .target
        .as_ref()
        .and_then(|t| t["browserDatabase"]["schema"].as_str())
        .ok_or(UNKNOWN)?;
    if crate::recognize::browser_sql(kind).as_deref() != Some(sql)
        || sql.iter().any(|s| !s.contains(" WHERE "))
    {
        return Err("Unexpected browser operation".into());
    }
    let _gate = DB_GATE.lock().map_err(|_| "Database gate unavailable")?;
    identity(index, node)?;
    no_sidecars(path)?;
    checked(cancel)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW
        | OpenFlags::SQLITE_OPEN_PRIVATE_CACHE;
    let mut conn = Connection::open_with_flags(path, flags).map_err(sqlite_error)?;
    conn.busy_timeout(Duration::ZERO).map_err(sqlite_error)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(sqlite_error)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)
        .map_err(sqlite_error)?;
    conn.execute_batch(
        "PRAGMA trusted_schema=OFF; PRAGMA temp_store=MEMORY;
        PRAGMA secure_delete=ON; PRAGMA cache_spill=OFF; PRAGMA foreign_keys=ON;",
    )
    .map_err(sqlite_error)?;
    let mode: String = conn
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .map_err(sqlite_error)?;
    if mode != "delete" {
        return Err("Unsupported browser journal mode".into());
    }
    conn.execute_batch("BEGIN EXCLUSIVE")
        .map_err(sqlite_error)?;
    let result = (|| {
        identity(index, node)?;
        no_sidecars(path)?;
        // Read through SQLite's locked handle. A second open and close could
        // release POSIX locks, and time + size alone miss same-second edits.
        let digest = item
            .target
            .as_ref()
            .and_then(|t| t["browserDatabase"]["digest"].as_str())
            .ok_or(UNKNOWN)?;
        let locked = conn.serialize(rusqlite::MAIN_DB).map_err(sqlite_error)?;
        if locked.len() as u64 != node.logical || crate::store::digest(&*locked) != digest {
            return Err("Database contents changed since the preview".into());
        }
        drop(locked);
        let expected = verified_count(&conn, kind)?;
        if expected == 0 || Some(expected) != item.records {
            return Err("The selected records have changed".into());
        }
        let mut affected = 0usize;
        for statement in &template {
            checked(cancel)?;
            affected = affected.saturating_add(conn.execute(statement, []).map_err(sqlite_error)?);
        }
        if affected == 0 || verified_count(&conn, kind)? != 0 {
            return Err("The selected records have changed".into());
        }
        identity(index, node)?;
        checked(cancel)?;
        conn.execute_batch("COMMIT").map_err(sqlite_error)?;
        Ok(format!("Updated {affected} browser rows"))
    })();
    if result.is_err() && !conn.is_autocommit() {
        conn.execute_batch("ROLLBACK").map_err(sqlite_error)?;
    }
    result
}

#[cfg(test)]
pub(crate) mod samples {
    // Synthetic, minimal relational layouts exercise the same production gates
    // as all other inputs. None of the fixtures contains a real user profile.
    pub(crate) const CHROME_SCHEMA:&str="
        CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('version','70');
        CREATE TABLE urls(id INTEGER PRIMARY KEY,url TEXT,visit_count INTEGER,last_visit_time INTEGER);
        INSERT INTO urls VALUES (1,'example.org',1,100),(2,'example.net',2,200);
        CREATE TABLE visits(id INTEGER PRIMARY KEY,url INTEGER REFERENCES urls(id),visit_time INTEGER);
        INSERT INTO visits VALUES(1,1,100),(2,2,200);
        CREATE TABLE keyword_search_terms(url_id INTEGER REFERENCES urls(id),term TEXT);
        INSERT INTO keyword_search_terms VALUES (1,'test');
        CREATE TABLE downloads(id INTEGER PRIMARY KEY,target_path TEXT,start_time INTEGER);
        INSERT INTO downloads VALUES (3,'sample',100);
        CREATE TABLE downloads_url_chains(id INTEGER REFERENCES downloads(id),chain_index INTEGER,url TEXT);
        INSERT INTO downloads_url_chains VALUES(3,0,'example.com');
        CREATE TABLE history_sync_metadata(id INTEGER); INSERT INTO history_sync_metadata VALUES(1);";
    pub(crate) const FORMS:&str="
        CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('version','163');
        CREATE TABLE autocomplete(name TEXT,value TEXT,count INTEGER); INSERT INTO autocomplete VALUES('test','sample',1);
        CREATE TABLE autofill(name TEXT,value TEXT,count INTEGER);
        CREATE TABLE credit_cards(id INTEGER); INSERT INTO credit_cards VALUES(1);
        CREATE TABLE keywords(id INTEGER); INSERT INTO keywords VALUES(1);";
    pub(crate) const COOKIES:&str="
        CREATE TABLE meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO meta VALUES('version','24'),('keep','unchanged');
        CREATE TABLE cookies(creation_utc INTEGER,host_key TEXT,top_frame_site_key TEXT,name TEXT,value TEXT,
            encrypted_value BLOB,path TEXT,expires_utc INTEGER,is_secure INTEGER,is_httponly INTEGER,
            last_access_utc INTEGER,has_expires INTEGER,is_persistent INTEGER,priority INTEGER,samesite INTEGER,
            source_scheme INTEGER,source_port INTEGER,last_update_utc INTEGER,source_type INTEGER,has_cross_site_ancestor INTEGER);
        INSERT INTO cookies(creation_utc,host_key) VALUES(100,'example.org');";
    pub(crate) const GECKO_COOKIES:&str="
        PRAGMA user_version=16;
        CREATE TABLE moz_meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO moz_meta VALUES('keep','unchanged');
        CREATE TABLE moz_cookies(id INTEGER PRIMARY KEY,originAttributes TEXT,name TEXT,value TEXT,host TEXT,path TEXT,
            expiry INTEGER,lastAccessed INTEGER,creationTime INTEGER,isSecure INTEGER,isHttpOnly INTEGER,
            inBrowserElement INTEGER,sameSite INTEGER,schemeMap INTEGER,isPartitionedAttributeSet INTEGER);
        INSERT INTO moz_cookies(id,host,creationTime) VALUES(1,'example.org',100);";
    pub(crate) const GECKO_FORMS:&str="
        PRAGMA user_version=5;
        CREATE TABLE moz_meta(key TEXT PRIMARY KEY,value TEXT); INSERT INTO moz_meta VALUES('keep','unchanged');
        CREATE TABLE moz_formhistory(id INTEGER PRIMARY KEY,fieldname TEXT,value TEXT,timesUsed INTEGER,
            firstUsed INTEGER,lastUsed INTEGER,guid TEXT);
        INSERT INTO moz_formhistory(id,fieldname,timesUsed) VALUES(1,'example',1);";
    pub(crate) const PLACES:&str="
        PRAGMA user_version=82;
        CREATE TABLE moz_places(id INTEGER PRIMARY KEY,url TEXT,visit_count INTEGER,last_visit_date INTEGER,foreign_count INTEGER);
        CREATE TABLE moz_bookmarks(id INTEGER PRIMARY KEY,fk INTEGER REFERENCES moz_places(id),title TEXT);
        CREATE TABLE moz_historyvisits(id INTEGER PRIMARY KEY,place_id INTEGER REFERENCES moz_places(id),visit_date INTEGER);";
}

#[cfg(test)]
mod tests {
    use super::*;
    use samples::{CHROME_SCHEMA, PLACES};

    struct Sample {
        temp: tempfile::TempDir,
        file: std::path::PathBuf,
    }
    impl Sample {
        fn new(relative: &str, sql: &str) -> Self {
            let temp = tempfile::tempdir().unwrap();
            let file = temp.path().join(relative);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            Connection::open(&file).unwrap().execute_batch(sql).unwrap();
            Self { temp, file }
        }
        fn selection(&self, key: &str) -> (Index, Item) {
            let index = smd_platform::index(self.temp.path(), 1, &AtomicBool::new(false)).unwrap();
            let item = crate::recognize::recognize(&index, 30, false, false)
                .into_iter()
                .filter(|t| t.kind == "browser")
                .flat_map(|t| t.items)
                .find(|i| i.id.starts_with(&format!("browser:{key}:")))
                .unwrap();
            assert_eq!(item.tier, Tier::Erase);
            (index, item)
        }
        fn rows(&self, sql: &str) -> i64 {
            let c =
                Connection::open_with_flags(&self.file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            c.query_row(sql, [], |row| row.get(0)).unwrap()
        }
    }
    fn apply(index: &Index, item: &Item) -> Result<String, String> {
        let Action::Erase { db, sql } = &item.action else {
            panic!("not an erase action");
        };
        erase(index, item, db, sql, &AtomicBool::new(false))
    }

    const CHROME: &str = ".config/google-chrome/Default/History";
    const FIREFOX: &str = ".mozilla/firefox/demo.default/places.sqlite";

    #[test]
    fn chromium_history_keeps_downloads_and_metadata() {
        let app = Sample::new(CHROME, CHROME_SCHEMA);
        let (index, item) = app.selection("history");
        apply(&index, &item).unwrap();
        for sql in [
            "SELECT count(*) FROM urls",
            "SELECT count(*) FROM visits",
            "SELECT count(*) FROM keyword_search_terms",
        ] {
            assert_eq!(app.rows(sql), 0);
        }
        for sql in [
            "SELECT count(*) FROM meta",
            "SELECT count(*) FROM history_sync_metadata",
            "SELECT count(*) FROM downloads",
            "SELECT count(*) FROM downloads_url_chains",
        ] {
            assert_eq!(app.rows(sql), 1);
        }
        let (index, item) = app.selection("downloads");
        apply(&index, &item).unwrap();
        assert_eq!(app.rows("SELECT count(*) FROM downloads"), 0);
        assert_eq!(app.rows("SELECT count(*) FROM downloads_url_chains"), 0);
    }

    #[test]
    fn chromium_forms_preserve_cards_and_use_only_the_scanned_profile() {
        let app = Sample::new(
            "AppData/Local/Microsoft/Edge/User Data/Profile 1/Web Data",
            &format!(
                "{} INSERT INTO autofill VALUES('second','sample',1);",
                samples::FORMS
            ),
        );
        let (index, item) = app.selection("forms");
        assert_eq!(item.records, Some(2));
        apply(&index, &item).unwrap();
        assert_eq!(app.rows("SELECT count(*) FROM autocomplete"), 0);
        assert_eq!(app.rows("SELECT count(*) FROM autofill"), 0);
        assert_eq!(app.rows("SELECT count(*) FROM credit_cards"), 1);
        assert_eq!(app.rows("SELECT count(*) FROM keywords"), 1);
    }

    #[test]
    fn single_table_templates_only_remove_their_own_rows() {
        for (file, kind, table) in [
            (
                ".config/chromium/Default/Network/Cookies",
                "cookies",
                "cookies",
            ),
            (
                ".mozilla/firefox/test.default/cookies.sqlite",
                "cookies",
                "moz_cookies",
            ),
            (
                ".mozilla/firefox/test.default/formhistory.sqlite",
                "forms",
                "moz_formhistory",
            ),
        ] {
            let (schema, keep) = match table {
                "cookies" => (samples::COOKIES, "meta"),
                "moz_cookies" => (samples::GECKO_COOKIES, "moz_meta"),
                "moz_formhistory" => (samples::GECKO_FORMS, "moz_meta"),
                _ => unreachable!(),
            };
            let app = Sample::new(file, schema);
            let (index, item) = app.selection(kind);
            apply(&index, &item).unwrap();
            assert_eq!(app.rows(&format!("SELECT count(*) FROM {table}")), 0);
            assert_eq!(
                app.rows(&format!(
                    "SELECT count(*) FROM {keep} WHERE key='keep' AND value='unchanged'"
                )),
                1
            );
        }
    }

    #[test]
    fn firefox_keeps_bookmarked_places_even_when_foreign_count_is_stale() {
        let app = Sample::new(
            FIREFOX,
            &format!(
                "{PLACES}
            INSERT INTO moz_places VALUES(1,'one',2,100,0),(2,'two',3,200,0),(3,'three',1,300,1);
            INSERT INTO moz_bookmarks VALUES(1,1,'keep');
            INSERT INTO moz_historyvisits VALUES (1,1,100),(2,2,200),(3,3,300);"
            ),
        );
        let (index, item) = app.selection("history");
        apply(&index, &item).unwrap();
        assert_eq!(app.rows("SELECT count(*) FROM moz_historyvisits"), 0);
        assert_eq!(app.rows("SELECT count(*) FROM moz_bookmarks"), 1);
        assert_eq!(app.rows("SELECT count(*) FROM moz_places WHERE id IN(1,3) AND visit_count=0 AND last_visit_date IS NULL"),2);
        assert_eq!(app.rows("SELECT count(*) FROM moz_places WHERE id=2"), 0);
    }

    #[test]
    fn late_constraint_failure_rolls_back_the_whole_transaction() {
        let schema = PLACES.replace(
            "visit_count INTEGER",
            "visit_count INTEGER CHECK(visit_count>0)",
        );
        let app = Sample::new(
            FIREFOX,
            &format!(
                "{schema}
            INSERT INTO moz_places VALUES(1,'one',2,100,1),(2,'two',3,200,0);
            INSERT INTO moz_bookmarks VALUES(1,1,'keep');
            INSERT INTO moz_historyvisits VALUES (1,1,100),(2,2,200);"
            ),
        );
        let (index, item) = app.selection("history");
        assert!(apply(&index, &item).unwrap_err().contains("SQLite"));
        assert_eq!(app.rows("SELECT count(*) FROM moz_historyvisits"), 2);
        assert_eq!(app.rows("SELECT count(*) FROM moz_places"), 2);
    }

    #[test]
    fn tampered_template_cancel_and_stale_identity_all_leave_history_alone() {
        let app = Sample::new(CHROME, CHROME_SCHEMA);
        let (index, mut item) = app.selection("history");
        let Action::Erase { db, sql } = &item.action else {
            unreachable!()
        };
        assert_eq!(
            erase(&index, &item, db, sql, &AtomicBool::new(true)),
            Err("Cancelled".into())
        );
        let mut forged = sql.clone();
        forged.push("DELETE FROM meta".into());
        assert!(erase(&index, &item, db, &forged, &AtomicBool::new(false)).is_err());
        if let Action::Erase { ref mut sql, .. } = item.action {
            *sql = forged;
        }
        assert!(apply(&index, &item).is_err());
        let (index, valid) = app.selection("history");
        fs::rename(&app.file, app.file.with_extension("original")).unwrap();
        Connection::open(&app.file)
            .unwrap()
            .execute_batch(CHROME_SCHEMA)
            .unwrap();
        assert!(apply(&index, &valid).is_err());
        assert_eq!(app.rows("SELECT count(*) FROM urls"), 2);
        assert_eq!(app.rows("SELECT count(*) FROM meta"), 1);
    }

    #[test]
    fn database_lock_and_unverified_sidecars_abort_without_writes() {
        let app = Sample::new(CHROME, CHROME_SCHEMA);
        let (index, item) = app.selection("history");
        let connection = Connection::open(&app.file).unwrap();
        connection
            .execute_batch("BEGIN EXCLUSIVE; SELECT * FROM urls;")
            .unwrap();
        assert!(apply(&index, &item).is_err());
        connection.execute_batch("ROLLBACK").unwrap();
        drop(connection);
        assert_eq!(app.rows("SELECT count(*) FROM urls"), 2);
        let journal = app.file.with_file_name("History-journal");
        fs::write(&journal, b"sentinel").unwrap();
        assert!(apply(&index, &item).is_err());
        assert_eq!(fs::read(journal).unwrap(), b"sentinel");
    }

    #[test]
    fn active_schema_features_remain_untrusted() {
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE urls(id INTEGER); CREATE VIEW proxy AS SELECT * FROM urls;")
            .unwrap();
        assert!(check_schema(&c).is_err());
        let c = Connection::open_in_memory().unwrap();
        c.execute_batch("PRAGMA foreign_keys=ON; CREATE TABLE urls(id INTEGER); CREATE TRIGGER hook AFTER DELETE ON urls BEGIN INSERT INTO urls VALUES (1); END;").unwrap();
        assert!(check_schema(&c).is_err());
    }

    fn assert_guidance_only(app: &Sample) {
        let before = fs::read(&app.file).unwrap();
        let index = smd_platform::index(app.temp.path(), 1, &AtomicBool::new(false)).unwrap();
        let rows = crate::recognize::recognize(&index, 30, false, false)
            .into_iter()
            .filter(|t| t.kind == "browser")
            .flat_map(|t| t.items)
            .collect::<Vec<_>>();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|i| i.action == Action::None
            && i.tier == Tier::Guide
            && i.records.is_none()
            && !i.preselected));
        assert_eq!(fs::read(&app.file).unwrap(), before);
    }

    #[test]
    fn unsupported_versions_and_lookalike_tables_are_guidance_only() {
        for extra in [
            "UPDATE meta SET value='71' WHERE key='version'",
            "DELETE FROM meta WHERE key='version'",
            "ALTER TABLE urls ADD unrelated TEXT",
            "CREATE TABLE bookmarks(id INTEGER)",
            "DROP TABLE keyword_search_terms",
            "CREATE TRIGGER changed AFTER DELETE ON visits BEGIN DELETE FROM downloads; END;",
        ] {
            assert_guidance_only(&Sample::new(CHROME, &format!("{CHROME_SCHEMA} {extra}")));
        }
        assert_guidance_only(&Sample::new(
            ".config/chromium/Default/Cookies",
            "CREATE TABLE cookies(id INTEGER); INSERT INTO cookies VALUES(1);",
        ));
        assert_guidance_only(&Sample::new(
            FIREFOX,
            &format!("{PLACES} PRAGMA user_version=83;"),
        ));
    }

    #[test]
    fn cascades_and_preexisting_orphans_block_approval() {
        let cascading = CHROME_SCHEMA.replace(
            "REFERENCES urls(id)",
            "REFERENCES urls(id) ON DELETE CASCADE",
        );
        assert_guidance_only(&Sample::new(CHROME, &cascading));
        let orphan = format!("{CHROME_SCHEMA} PRAGMA foreign_keys=OFF; UPDATE visits SET url=999;");
        assert_guidance_only(&Sample::new(CHROME, &orphan));
    }

    #[test]
    fn unrelated_history_rows_and_downloads_survive_filtered_removal() {
        let app = Sample::new(
            CHROME,
            &format!(
                "{CHROME_SCHEMA} INSERT INTO urls VALUES(9,'kept',0,0);
            INSERT INTO keyword_search_terms VALUES(9,'keep');"
            ),
        );
        let (index, item) = app.selection("history");
        assert_eq!(item.records, Some(2));
        apply(&index, &item).unwrap();
        assert_eq!(
            app.rows("SELECT COUNT(*) FROM urls WHERE id=9 AND url='kept'"),
            1
        );
        assert_eq!(
            app.rows("SELECT COUNT(*) FROM keyword_search_terms WHERE url_id=9 AND term='keep'"),
            1
        );
        assert_eq!(app.rows("SELECT COUNT(*) FROM downloads WHERE id=3"), 1);
        assert_eq!(app.rows("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    }

    #[test]
    fn identical_size_timestamp_and_row_count_cannot_reuse_a_preview() {
        let app = Sample::new(CHROME, CHROME_SCHEMA);
        let (index, item) = app.selection("history");
        let meta = fs::metadata(&app.file).unwrap();
        Connection::open(&app.file)
            .unwrap()
            .execute("UPDATE urls SET url='example.com' WHERE id=1", [])
            .unwrap();
        fs::File::options()
            .write(true)
            .open(&app.file)
            .unwrap()
            .set_modified(meta.modified().unwrap())
            .unwrap();
        assert_eq!(fs::metadata(&app.file).unwrap().len(), meta.len());
        assert!(apply(&index, &item).is_err());
        assert_eq!(
            app.rows("SELECT COUNT(*) FROM urls WHERE id=1 AND url='example.com'"),
            1
        );
        assert_eq!(app.rows("SELECT COUNT(*) FROM visits"), 2);
    }
}
