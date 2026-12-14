//! Compare release builds on identical synthetic trees. No file contents
//! or paths leave the process. Use a dedicated state directory for each build.
use sha2::{Digest, Sha256};
use std::{env, path::PathBuf, sync::atomic::AtomicBool, time::Instant};

fn main() {
    let mut args = env::args_os().skip(1);
    let root = PathBuf::from(args.next().expect("explicit test directory"));
    let threads: usize = args.next().unwrap().to_str().unwrap().parse().unwrap();
    let state = PathBuf::from(env::var_os("SMD_HOME").expect("private SMD_HOME required"));
    assert!(root.is_absolute() && state.is_absolute() && !state.starts_with(&root));
    let start = Instant::now();
    let mut tree = smd_platform::index(&root, threads, &AtomicBool::new(false)).unwrap();
    let scan = start.elapsed();
    // The free-space counter also includes the benchmark's own state files.
    let free = tree.volume_free;
    tree.volume_free = 0;
    let t = Instant::now();
    let things = smd_engine::recognize::recognize(&tree, 30, false, false);
    let classify = t.elapsed();
    tree.volume_free = free;
    let t = Instant::now();
    smd_engine::save_scan(&tree).unwrap();
    let save = t.elapsed();
    let t = Instant::now();
    let restored = smd_engine::load_scan(&root).unwrap().unwrap();
    let load = t.elapsed();
    assert_eq!(restored, tree);
    drop(restored);
    let mut hash = Sha256::new();
    for node in &tree.entries {
        let raw = node.path.as_os_str().as_encoded_bytes();
        hash.update(raw.len().to_le_bytes());
        hash.update(raw);
        hash.update([node.is_dir as u8, node.incomplete as u8]);
        hash.update(node.id.to_le_bytes());
        for n in [node.bytes, node.logical, node.modified as u64, node.links] {
            hash.update(n.to_le_bytes());
        }
    }
    let digest = hex::encode(hash.finalize());
    let report = hex::encode(Sha256::digest(serde_json::to_vec(&things).unwrap()));
    println!(
        "{}",
        serde_json::json!({"scan":scan.as_secs_f64(),"classify":classify.as_secs_f64(),
        "save":save.as_secs_f64(),"load":load.as_secs_f64(),"entries":tree.entries.len(),
        "summary":tree.summary,"nodes":digest,"report":report,"volume":tree.volume_id,
        "total":tree.volume_total, "sqlite":state.join("smd.sqlite").metadata().unwrap().len()})
    );
}
