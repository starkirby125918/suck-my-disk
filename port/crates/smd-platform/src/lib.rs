//! Platform-specific metadata behind one read-only, single-volume traversal.

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("smd-platform currently targets Windows and Linux");

use smd_core::{Counter, Summary};
use std::{fs, io, path::Path};

struct Directory {
    entries: fs::ReadDir,
    // Keep the directory open while looking up its children.
    handle: fs::File,
}

enum Entry {
    Directory(Box<Directory>),
    File {
        id: u128,
        logical: u64,
        allocated: u64,
    },
    Skip,
}

/// The root must be an accessible directory. An inaccessible child makes
/// the result partial, without preventing traversal of its siblings.
pub fn scan(root: &Path) -> io::Result<Summary> {
    let (volume, first) = native::open_root(root)?;
    let mut stack = vec![first];
    let mut counter = Counter::default();

    while let Some(parent) = stack.last_mut() {
        let Some(child) = parent.entries.next() else {
            stack.pop();
            continue;
        };
        match child.and_then(|entry| volume.inspect(&parent.handle, entry)) {
            Ok(Entry::Directory(dir)) => {
                counter.summary.directories += 1;
                stack.push(*dir);
            }
            Ok(Entry::File {
                id,
                logical,
                allocated,
            }) => counter.record_file(id, logical, allocated),
            Ok(Entry::Skip) => counter.summary.skipped += 1,
            Err(_) => counter.summary.errors += 1,
        }
    }
    Ok(counter.summary)
}

#[cfg(test)]
mod tests;
