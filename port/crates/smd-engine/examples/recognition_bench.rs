//! Time recognition alone on a fixed, already-sorted synthetic index.
//! cargo run --locked --release -p smd-engine --example recognition_bench
//! Compare the complete JSON (with the temporary root normalized) across runs.
use sha2::{Digest, Sha256};
use smd_core::{Index, Node, Summary};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn add(index: &mut Index, path: &Path, dir: bool, size: u64) {
    index.entries.push(Node {
        path: path.to_owned(),
        bytes: size,
        logical: size,
        modified: 1_600_000_000,
        is_dir: dir,
        id: index.entries.len() as u128 + 1,
        links: 1,
        incomplete: false,
    });
    if dir {
        index.summary.directories += 1;
    } else {
        index.summary.files += 1;
        index.summary.unique_files += 1;
        index.summary.logical_bytes += size;
        index.summary.allocated_bytes += size;
    }
}

fn sample(root: &Path, case: &str) -> Index {
    let mut index = Index {
        root: root.to_owned(),
        entries: Vec::new(),
        summary: Summary::default(),
        volume_total: 1 << 40,
        volume_free: 1 << 36,
        volume_id: "synthetic".into(),
    };
    let git = case == "git";
    if git {
        let mut cmd = Command::new("git");
        cmd.current_dir(root);
        for (key, _) in std::env::vars_os() {
            if key.to_string_lossy().starts_with("GIT_") {
                cmd.env_remove(key);
            }
        }
        assert!(
            cmd.args(["init", "-q", "--template="])
                .status()
                .unwrap()
                .success()
        );
        fs::write(root.join(".gitignore"), b"build/\n").unwrap();
        add(&mut index, &root.join(".git"), true, 0);
        add(&mut index, &root.join(".gitignore"), false, 7);
    }
    let (parts, files) = if git { (24, 3) } else { (100, 1_000) };
    for i in 0..parts {
        let mut dir = root.join(format!("group-{i}"));
        let size = 30_000_000;
        add(&mut index, &dir, true, size + 1);
        if case != "ordinary" {
            add(&mut index, &dir.join("package.json"), false, 1);
        }
        for segment in ["nested", "project", "src", "one", "two", "three"] {
            dir.push(segment);
            add(&mut index, &dir, true, size);
        }
        if git {
            let build = root.join(format!("group-{i}/build"));
            fs::create_dir_all(&build).unwrap();
            add(&mut index, &build, true, size);
            add(&mut index, &build.join("app.js"), false, size);
        }
        for j in 0..files {
            add(
                &mut index,
                &dir.join(format!("item-{j}.txt")),
                false,
                size / files,
            );
        }
    }
    index.entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    index
}

fn main() {
    let cases: Vec<_> = std::env::args().skip(1).collect();
    for case in ["ordinary", "projects", "git"] {
        if !cases.is_empty() && !cases.iter().any(|arg| arg == case) {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let scope = dir.path().join("corpus");
        fs::create_dir(&scope).unwrap();
        let index = sample(&scope, case);
        let root = serde_json::to_string(&scope).unwrap();
        let mut samples = Vec::new();
        let mut fingerprint = String::new();
        for _ in 0..5 {
            let start = Instant::now();
            let report = smd_engine::recognize::recognize(&index, 30, false, false);
            samples.push(start.elapsed());
            let text = serde_json::to_string(&report).unwrap();
            let normalized = text.replace(&root[1..root.len() - 1], "<root>");
            let next = hex::encode(Sha256::digest(normalized));
            if !fingerprint.is_empty() {
                assert_eq!(fingerprint, next);
            }
            fingerprint = next;
            if case == "git" {
                assert_eq!(report.iter().filter(|t| t.kind == "project").count(), 1);
                assert_eq!(
                    report
                        .iter()
                        .find(|t| t.kind == "project")
                        .unwrap()
                        .items
                        .len(),
                    24
                );
            }
        }
        samples.sort();
        println!(
            "{case} nodes={} p50_ms={:.2} sha256={fingerprint}",
            index.entries.len(),
            samples[2].as_secs_f64() * 1_000.
        );
    }
}
