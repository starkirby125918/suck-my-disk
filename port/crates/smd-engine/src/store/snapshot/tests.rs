use super::*;
use rusqlite::{ErrorCode, limits::Limit::SQLITE_LIMIT_LENGTH};

static STOP: AtomicBool = AtomicBool::new(false);

fn tree(root: &Path, count: u64, prefix: &str) -> Index {
    let mut index = smd_platform::index(root, 1, &STOP).unwrap();
    index.entries = (0..count)
        .map(|i| Node {
            path: root.join(format!("{prefix}条目-{i:08}")),
            id: u128::MAX - u128::from(i),
            is_dir: false,
            incomplete: i % 2 == 0,
            links: i + 1,
            bytes: u64::MAX - i,
            logical: i,
            modified: -(i as i64),
        })
        .collect();
    index.summary.files = count;
    index
}

fn setup() -> Connection {
    let mut db = Connection::open_in_memory().unwrap();
    migrate(&mut db).unwrap();
    db
}

fn save_index(db: &mut Connection, index: &Index) {
    let tx = db.transaction().unwrap();
    save(&tx, "key", index, None, &STOP).unwrap();
    tx.commit().unwrap();
}

#[test]
fn old_single_blob_hits_sqlite_toobig_but_split_nodes_and_report_round_trip() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let index = tree(root, 12_000, "project/");
    let mut db = setup();
    let lim = parts::SIZE as i32 + 512;
    db.set_limit(SQLITE_LIMIT_LENGTH, lim).unwrap();
    // Just the old path arrays already exceeded this connection's limit.
    let mut data = Vec::new();
    let mut path = Vec::new();
    for n in &index.entries {
        path.clear();
        encode(n.path.strip_prefix(root).unwrap(), &mut path);
        #[cfg(windows)]
        let native = path
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .collect::<Vec<_>>();
        #[cfg(unix)]
        let native = &path;
        serde_json::to_writer(&mut data, &native).unwrap();
    }
    assert!(data.len() > lim as usize);
    let err = db
        .execute("INSERT INTO snapshots VALUES('key',0,'old',?1)", [&data])
        .unwrap_err();
    assert_eq!(err.sqlite_error_code(), Some(ErrorCode::TooBig));
    let report = Report {
        created_at: iso_time(now()),
        volume_total: 1,
        volume_free: 0,
        scanned: 0,
        language: None,
        things: vec![Thing {
            title: "跨块😀".repeat(parts::SIZE / 3),
            ..Default::default()
        }],
    };
    let tx = db.transaction().unwrap();
    save(
        &tx,
        "key",
        &index,
        Some((&report, Options::default(), "generation")),
        &STOP,
    )
    .unwrap();
    tx.commit().unwrap();
    assert_eq!(
        db.query_row("SELECT max(length(data)) FROM scan_parts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        parts::SIZE as i64
    );
    let (actual, report_row) = read(&mut db, "key", root.into()).unwrap().unwrap();
    assert_eq!(actual, index);
    let (restored, _, id) = report_row.unwrap();
    assert_eq!(restored.things, report.things);
    assert_eq!(id, "generation");
}

#[test]
fn rejects_bad_lengths_parent_paths_invalid_order_and_metadata_flags() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let mut index = tree(root, 2, "");
    let mut data = vec![];
    encode_nodes(&mut data, &index).unwrap();
    for end in [0, 3, 8, data.len() - 1] {
        assert!(decode_nodes(&mut &data[..end], root, index.summary).is_err());
    }
    let mut malformed = data.clone();
    malformed[..4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(decode_nodes(&mut &malformed[..], root, index.summary).is_err());
    let flags = data.len() - 49;
    data[flags] = 4;
    assert!(decode_nodes(&mut &data[..], root, index.summary).is_err());
    for path in [root.join("../outside"), index.entries[0].path.clone()] {
        index.entries[1].path = path;
        data.clear();
        encode_nodes(&mut data, &index).unwrap();
        assert!(decode_nodes(&mut &data[..], root, index.summary).is_err());
    }
}

#[test]
fn lossless_native_names_include_unpaired_surrogates_or_non_utf8() {
    #[cfg(windows)]
    let name = {
        use std::os::windows::ffi::OsStringExt;
        std::ffi::OsString::from_wide(&[0xdc00, 0x6d4b, 0xd800])
    };
    #[cfg(unix)]
    let name = {
        use std::os::unix::ffi::OsStringExt;
        std::ffi::OsString::from_vec(vec![0xff, 0x61, 0xfe])
    };
    let mut data = Vec::new();
    encode(Path::new(&name), &mut data);
    assert_eq!(decode(&data).unwrap().as_os_str(), name);
    assert!(decode(&[0, 0]).is_err());
    #[cfg(windows)]
    assert!(decode(&[1]).is_err());
}

#[test]
fn missing_extra_corrupt_and_reordered_parts_cannot_publish_a_cache_hit() {
    let temp = tempfile::tempdir().unwrap();
    let index = tree(temp.path(), 12_000, "");
    let mut db = setup();
    for sql in [
        "DELETE FROM scan_parts WHERE part=1",
        "INSERT INTO scan_parts VALUES('key','',999,X'00')",
        "UPDATE scan_parts SET data=zeroblob(length(data)) WHERE part=0",
        "UPDATE scan_parts SET part=part+100",
        "UPDATE scan_parts SET data=substr(data,1,100) WHERE part=1",
    ] {
        save_index(&mut db, &index);
        db.execute(sql, []).unwrap();
        assert!(read(&mut db, "key", index.root.clone()).unwrap().is_none());
    }
    let empty = tree(temp.path(), 0, "");
    save_index(&mut db, &empty);
    assert_eq!(
        read(&mut db, "key", index.root.clone()).unwrap().unwrap().0,
        empty
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM scan_parts", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
}

#[test]
fn interrupted_and_failed_writes_preserve_the_previous_generation() {
    let temp = tempfile::tempdir().unwrap();
    let index = tree(temp.path(), 2, "");
    let mut db = setup();
    save_index(&mut db, &index);
    for interrupt in [true, false] {
        let tx = db.transaction().unwrap();
        let stop = AtomicBool::new(false);
        let result = parts::store(&tx, "key", "", &stop, |out| {
            out.write_all(&vec![42; parts::SIZE])?;
            if interrupt {
                stop.store(true, Ordering::Release);
                out.write_all(&vec![43; parts::SIZE])
            } else {
                Err(io::ErrorKind::StorageFull.into())
            }
        });
        assert!(result.is_err());
        drop(tx);
        assert_eq!(
            read(&mut db, "key", index.root.clone()).unwrap().unwrap().0,
            index
        );
    }
}

#[test]
#[ignore = "capacity test, requires about 1 GiB free memory"]
fn long_path_index_would_exceed_the_default_sqlite_limit() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = setup();
    let prefix = format!("{}/", "x".repeat(200)).repeat(5);
    let count = 250_001;
    let index = tree(temp.path(), count, &prefix);
    // Each x alone cost four bytes ("120,") on both legacy platforms.
    let lower_bound = count * 1000 * 4;
    let limit = db.limit(SQLITE_LIMIT_LENGTH).unwrap() as u64;
    assert!(lower_bound > limit);
    save_index(&mut db, &index);
    let bytes: i64 = db
        .query_row("SELECT sum(length(data)) FROM scan_parts", [], |r| r.get(0))
        .unwrap();
    let actual = read(&mut db, "key", index.root.clone()).unwrap().unwrap().0;
    assert_eq!(index, actual);
    eprintln!(
        "{count} exact rows, old path arrays >= {lower_bound} B, limit {limit} B, new payload {bytes} B"
    );
}

#[test]
#[ignore = "disk capacity test, requires 1.1 GB of temporary space"]
fn streamed_payload_crosses_the_real_default_sqlite_limit() {
    let temp = tempfile::tempdir().unwrap();
    let mut db = Connection::open(temp.path().join("large.sqlite")).unwrap();
    migrate(&mut db).unwrap();
    let limit = db.limit(SQLITE_LIMIT_LENGTH).unwrap();
    assert_eq!(limit, 1_000_000_000);
    let n = limit + 1;
    let err = db
        .execute(
            "INSERT INTO snapshots VALUES('key',0,'old',zeroblob(?1))",
            [n],
        )
        .unwrap_err();
    assert_eq!(err.sqlite_error_code(), Some(ErrorCode::TooBig));
    let tx = db.transaction().unwrap();
    let expected = n as u64;
    let stream = parts::store(&tx, "key", "", &STOP, |out| {
        io::copy(&mut io::repeat(0xab).take(expected), out)?;
        Ok(())
    })
    .unwrap();
    tx.commit().unwrap();
    let tx = db.transaction().unwrap();
    let read = stream
        .load(&tx, "key", "", |input| io::copy(input, &mut io::sink()))
        .unwrap();
    assert_eq!(read, expected);
    let rows: i64 = tx
        .query_row("SELECT count(*) FROM scan_parts", [], |r| r.get(0))
        .unwrap();
    eprintln!("old {err}, new {read} bytes in {rows} parts, SHA-256 verified");
}
