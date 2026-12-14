//! Back up committed SQLite state, including WAL pages, before a handoff.
//! Never restore over a live state database: another component may have made
//! new journal entries since the snapshot was taken.
use super::transport::active;
use crate::store::msg as io_error;
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

pub(super) fn backup(version: &str, cancel: &AtomicBool) -> Result<Option<PathBuf>, String> {
    let dir = crate::store::state()?;
    let db = dir.join("smd.sqlite");
    match fs::symlink_metadata(&db) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(io_error(e)),
        Ok(_) => {}
    }
    let source = crate::store::db()?;
    copy(&source, &dir, version, cancel).map(Some)
}

fn copy(
    source: &Connection,
    dir: &Path,
    version: &str,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    active(cancel)?;
    let prefix = format!("before-{version}-");
    let file = tempfile::Builder::new()
        .prefix(&prefix)
        .suffix(".sqlite")
        .tempfile_in(dir)
        .map_err(io_error)?;
    let mut target = Connection::open_with_flags(
        file.path(),
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(io_error)?;
    let start = Instant::now();
    {
        let job = Backup::new(source, &mut target).map_err(io_error)?;
        loop {
            active(cancel)?;
            match job.step(256).map_err(io_error)? {
                StepResult::Done => break,
                StepResult::More => {}
                StepResult::Busy | StepResult::Locked => {
                    std::thread::sleep(Duration::from_millis(50))
                }
                _ => return Err("Database backup failed / 状态备份失败".into()),
            }
            if start.elapsed() > Duration::from_secs(120) {
                return Err("Database backup timed out / 状态备份超时".into());
            }
        }
    }
    target
        .execute_batch("PRAGMA journal_mode=DELETE;")
        .map_err(io_error)?;
    let ok: String = target
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(io_error)?;
    if ok != "ok" {
        return Err("Database backup verification failed / 备份校验失败".into());
    }
    target.close().map_err(|(_, e)| io_error(e))?;
    active(cancel)?;
    file.as_file().sync_all().map_err(io_error)?;
    let (_, saved) = file.keep().map_err(io_error)?;
    Ok(saved)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn backup_contains_wal_commits_and_cannot_overwrite_a_previous_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = Connection::open(dir.path().join("test.sqlite")).unwrap();
        source.execute_batch("PRAGMA journal_mode=WAL;CREATE TABLE sample(value INTEGER);INSERT INTO sample VALUES(1);").unwrap();
        let save = || copy(&source, dir.path(), "1.0.0", &AtomicBool::new(false)).unwrap();
        let first = save();
        source
            .execute_batch("INSERT INTO sample VALUES(2)")
            .unwrap();
        let second = save();
        assert_ne!(first, second);
        for (file, count) in [(first, 1), (second, 2)] {
            let db = Connection::open(file).unwrap();
            assert_eq!(
                db.query_row("SELECT count(*) FROM sample", [], |r| r.get::<_, i32>(0))
                    .unwrap(),
                count
            );
        }
        assert!(copy(&source, dir.path(), "1.0.0", &AtomicBool::new(true)).is_err());
    }
}
