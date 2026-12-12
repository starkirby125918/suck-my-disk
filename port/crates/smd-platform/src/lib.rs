//! Platform-specific metadata behind one read-only, single-volume traversal.

pub mod refresh;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod native;
#[cfg(windows)]
#[path = "windows.rs"]
mod native;
#[cfg(not(any(windows, target_os = "linux")))]
compile_error!("smd-platform currently targets Windows and Linux");

use smd_core::{Counter, Index, Node, Summary};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, mpsc};
use std::{fs, io, thread};

struct Directory {
    entries: fs::ReadDir,
    handle: fs::File,
    #[cfg(windows)]
    _parents: Vec<fs::File>,
}

struct Space {
    total: u64,
    free: u64,
    id: String,
}

pub use native::volumes;

/// Free space available to this user on the selected directory's volume.
pub fn volume_free(path: &Path) -> io::Result<u64> {
    Ok(native::open_root(path)?.space()?.free)
}

/// Read a bounded header through a revalidated handle. A report's display
/// strings alone never grant access to a file.
pub fn read_prefix(index: &Index, node: &Node, limit: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    if limit > 8 * 1024 * 1024 {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    if node.is_dir || node.links != 1 {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let (volume, directory) = checked_parent(index, node)?;
    let file = volume.open_verified(&directory, node)?;
    let mut data = Vec::new();
    file.take(limit as u64).read_to_end(&mut data)?;
    Ok(data)
}

fn checked_parent(index: &Index, node: &Node) -> io::Result<(native::Volume, Directory)> {
    let denied = || io::Error::new(io::ErrorKind::PermissionDenied, "unverified scan entry");
    let rel = node.path.strip_prefix(&index.root).map_err(|_| denied())?;
    if rel.as_os_str().is_empty()
        || rel
            .components()
            .any(|c| !matches!(c, std::path::Component::Normal(_)))
        || node.path.iter().any(private_name)
        || node.incomplete
        || node.links == 0
    {
        return Err(denied());
    }
    let lookup = |path: &Path| {
        index
            .entries
            .binary_search_by(|entry| entry.path.as_path().cmp(path))
            .ok()
            .map(|i| &index.entries[i])
    };
    if lookup(&node.path) != Some(node) {
        return Err(denied());
    }
    let volume = native::open_root(&index.root)?;
    if volume.space()?.id != index.volume_id {
        return Err(denied());
    }
    let parent = node.path.parent().ok_or_else(denied)?;
    let expected = if parent == index.root {
        None
    } else {
        Some(lookup(parent).filter(|p| p.is_dir).ok_or_else(denied)?.id)
    };
    let directory = volume.directory(parent, expected)?;
    Ok((volume, directory))
}

/// Read current identity without following links. Identity alone is not an
/// authorization to move an item.
pub fn fingerprint(path: &Path) -> io::Result<(String, u128)> {
    let absolute = std::path::absolute(path)?;
    if absolute.iter().any(private_name) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    match native::open_root(&absolute) {
        Ok(volume) => Ok((volume.space()?.id, volume.root_id()?)),
        Err(e) if e.kind() == io::ErrorKind::NotADirectory => {
            let parent = absolute.parent().ok_or(io::ErrorKind::InvalidInput)?;
            let volume = native::open_root(parent)?;
            Ok((volume.space()?.id, volume.file_id(&absolute)?))
        }
        Err(e) => Err(e),
    }
}

/// Move exactly one previously selected item to a recoverable destination.
/// The executor also enforces policy (Git, process use and user confirmation).
/// This backend has no permanent deletion fallback.
pub fn recycle(snapshot: &Index, node: &Node) -> io::Result<()> {
    let (volume, directory) = checked_parent(snapshot, node)?;
    let changed = || io::Error::other("target changed or is not safe to recycle");
    let git = |path: &Path| path.iter().any(|part| part.eq_ignore_ascii_case(".git"));
    if git(&node.path)
        || node
            .path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
    {
        return Err(changed());
    }
    for ancestor in node.path.ancestors().take_while(|p| *p != snapshot.root) {
        let position = snapshot
            .entries
            .binary_search_by(|entry| entry.path.as_path().cmp(ancestor))
            .map_err(|_| changed())?;
        let (current, id) = fingerprint(ancestor)?;
        if current != snapshot.volume_id || id != snapshot.entries[position].id {
            return Err(changed());
        }
    }
    if node.is_dir {
        let fresh = index(&node.path, 1, &AtomicBool::new(false))?;
        let start = snapshot.entries.partition_point(|n| n.path <= node.path);
        let old = snapshot.entries[start..]
            .iter()
            .take_while(|n| n.path.starts_with(&node.path));
        if fresh.volume_id != snapshot.volume_id
            || fresh.summary.errors != 0
            || fresh.summary.skipped != 0
            || fresh.entries.iter().any(|n| git(&n.path))
            || !fresh.entries.iter().eq(old)
        {
            return Err(changed());
        }
    }
    native::recycle(&volume, &directory, node)
}

fn check(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        Err(io::ErrorKind::Interrupted.into())
    } else {
        Ok(())
    }
}

fn private_name(name: &std::ffi::OsStr) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        ".ssh"
            | ".gnupg"
            | ".dsh"
            | ".aws"
            | ".kube"
            | ".password-store"
            | ".trash"
            | "$recycle.bin"
            | "system volume information"
            | "onedrive"
            | "smd-port"
            | "dropbox"
            | "google drive"
            | "icloud drive"
    ) || lower.starts_with(".trash-")
        || lower.starts_with("onedrive - ")
}

struct Job {
    path: PathBuf,
    // The position in the collector's vector and the object we inspected there.
    expected: Option<(usize, u128)>,
}

#[derive(Default)]
struct Listing {
    nodes: Vec<Node>,
    skipped: u64,
    errors: u64,
}

fn list(
    volume: &native::Volume,
    job: &Job,
    cancel: &AtomicBool,
    state: Option<&Path>,
) -> io::Result<Listing> {
    let dir = volume.directory(&job.path, job.expected.map(|(_, id)| id))?;
    let mut listing = Listing::default();
    for entry in dir.entries {
        check(cancel)?;
        let found = entry.and_then(|entry| {
            let name = entry.file_name();
            let path = job.path.join(&name);
            if private_name(&name)
                || Some(path.as_path()) == state
                || path.ends_with(".local/share/Trash")
            {
                return Ok(None);
            }
            volume.inspect(&dir.handle, entry, path)
        });
        match found {
            Ok(Some(node)) => listing.nodes.push(node),
            Ok(None) => listing.skipped += 1,
            Err(_) => listing.errors += 1,
        }
    }
    Ok(listing)
}

/// Count each hard-linked file once *within each directory*. Only files with
/// multiple names need extra bookkeeping. Fold children into their parents
/// before processing the parents themselves.
fn roll_up(entries: &mut [Node], parents: &[Option<usize>], cancel: &AtomicBool) -> io::Result<()> {
    let mut groups: HashMap<usize, HashMap<u128, u64>> = HashMap::new();
    for i in (0..entries.len()).rev() {
        check(cancel)?;
        let Some(parent) = parents[i] else { continue };
        let (before, rest) = entries.split_at_mut(i);
        let node = &rest[0];
        let dir = &mut before[parent];
        let mut bytes = node.bytes;
        if node.is_dir {
            if let Some(links) = groups.remove(&i) {
                let dest = groups.entry(parent).or_default();
                for (id, size) in links {
                    if dest.insert(id, size).is_some() {
                        bytes = bytes.saturating_sub(size);
                    }
                }
            }
        } else if node.links > 1
            && groups
                .entry(parent)
                .or_default()
                .insert(node.id, bytes)
                .is_some()
        {
            bytes = 0;
        }
        dir.incomplete |= node.incomplete;
        dir.modified = dir.modified.max(node.modified);
        dir.logical = dir.logical.saturating_add(node.logical);
        dir.bytes = dir.bytes.saturating_add(bytes);
    }
    Ok(())
}

/// A read failure at the root is fatal. Child failures are reflected in
/// summary.errors and propagate to all ancestors as Node.incomplete.
pub fn index(root: &Path, threads: usize, cancel: &AtomicBool) -> io::Result<Index> {
    check(cancel)?;
    let workers = match threads {
        0 => thread::available_parallelism()
            .map_or(1, usize::from)
            .min(8),
        1..=64 => threads,
        _ => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected 0..=64 threads",
            ));
        }
    };
    let root = std::path::absolute(root)?;
    let state = std::env::var_os("SMD_HOME").and_then(|p| std::path::absolute(p).ok());
    if root.iter().any(private_name)
        || root.ends_with(".local/share/Trash")
        || state.as_ref().is_some_and(|s| root.starts_with(s))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "protected directory",
        ));
    }
    let volume = native::open_root(&root)?;
    let space = volume.space()?;
    let mut counter = Counter::default();
    let mut entries: Vec<Node> = Vec::new();
    let mut parents = Vec::new();
    let mut queue = vec![Job {
        path: root.clone(),
        expected: None,
    }];
    let (submit, requests) = mpsc::channel::<Job>();
    let requests = Mutex::new(requests);
    thread::scope(|scope| -> io::Result<()> {
        let (done, receive) = mpsc::channel();
        // Drop the submitter on all returns, including cancellation, so blocked
        // workers leave recv() before the scope joins them.
        let submit = submit;
        for _ in 0..workers {
            let (done, requests, volume, state) =
                (done.clone(), &requests, &volume, state.as_deref());
            thread::Builder::new().spawn_scoped(scope, move || {
                loop {
                    let job = requests.lock().expect("scan request queue poisoned").recv();
                    let Ok(job) = job else { break };
                    let result = list(volume, &job, cancel, state);
                    if done.send((job.expected, result)).is_err() {
                        break;
                    }
                }
            })?;
        }
        drop(done);
        // Keep at most one in-flight directory per worker. Pending jobs own
        // paths and identities, never an unbounded set of open file handles.
        let mut active = 0;
        while active > 0 || !queue.is_empty() {
            check(cancel)?;
            while active < workers {
                let Some(job) = queue.pop() else { break };
                submit
                    .send(job)
                    .map_err(|_| io::Error::other("scan worker stopped"))?;
                active += 1;
            }
            let (expected, result) = receive.recv().map_err(io::Error::other)?;
            active -= 1;
            check(cancel)?;
            let parent = expected.map(|(i, _)| i);
            let listing = match result {
                Ok(listing) => listing,
                Err(err) if parent.is_none() => return Err(err),
                Err(_) => Listing {
                    errors: 1,
                    ..Listing::default()
                },
            };
            counter.summary.skipped += listing.skipped;
            counter.summary.errors += listing.errors;
            if let Some(i) = parent {
                entries[i].incomplete = listing.errors != 0 || listing.skipped != 0;
            }
            for node in listing.nodes {
                check(cancel)?;
                if node.is_dir {
                    counter.summary.directories += 1;
                    queue.push(Job {
                        path: node.path.clone(),
                        expected: Some((entries.len(), node.id)),
                    });
                } else {
                    counter.record_file(node.id, node.logical, node.bytes);
                }
                parents.push(parent);
                entries.push(node);
            }
        }
        Ok(())
    })?;
    roll_up(&mut entries, &parents, cancel)?;
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    check(cancel)?;
    Ok(Index {
        root,
        entries,
        summary: counter.summary,
        volume_total: space.total,
        volume_free: space.free,
        volume_id: space.id,
    })
}

pub fn scan(root: &Path) -> io::Result<Summary> {
    Ok(index(root, 0, &AtomicBool::new(false))?.summary)
}

#[cfg(test)]
mod tests;
