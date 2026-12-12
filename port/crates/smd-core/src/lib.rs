//! Accounting for a single-volume, read-only scan.

use serde::Serialize;
use std::collections::HashSet;
use std::path::PathBuf;

/// One native path. Never reconstruct a path for an operation from its display text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub path: PathBuf,
    pub is_dir: bool,
    /// File allocation, or the unique allocations reachable in this subtree.
    /// Two sibling trees can both contain a link to the same file.
    pub bytes: u64,
    /// Apparent bytes by name, including each hard link.
    pub logical: u64,
    /// Latest modification in this subtree, in Unix seconds.
    pub modified: i64,
    /// Only meaningful on the originating volume.
    pub id: u128,
    pub links: u64,
    /// Some descendants were excluded, unreadable, or could not be accounted for.
    pub incomplete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Index {
    pub root: PathBuf,
    pub summary: Summary,
    /// Sorted by native path. The root is represented by the summary alone.
    pub entries: Vec<Node>,
    pub volume_total: u64,
    pub volume_free: u64,
    pub volume_id: String,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
pub struct Summary {
    /// Regular file names, including each hard link.
    pub files: u64,
    /// Subdirectories visited, excluding the selected root.
    pub directories: u64,
    /// Sum of file lengths over all names.
    pub logical_bytes: u64,
    /// Known file allocations, once per identity. Excludes directory overhead.
    /// Shared extents across distinct files may still be counted more than once.
    pub allocated_bytes: u64,
    pub unique_files: u64,
    /// Objects intentionally omitted, e.g. links or mount points.
    pub skipped: u64,
    /// Unreadable entries or accounting failures. Totals may be incomplete.
    pub errors: u64,
}

/// File IDs are scoped to the caller's single volume. Keep the full Windows ID.
#[derive(Default)]
pub struct Counter {
    pub summary: Summary,
    seen: HashSet<u128>,
}

impl Counter {
    pub fn record_file(&mut self, id: u128, logical: u64, allocated: u64) {
        let s = &mut self.summary;
        s.files += 1;
        if let Some(total) = s.logical_bytes.checked_add(logical) {
            s.logical_bytes = total;
        } else {
            s.errors += 1;
        }
        if self.seen.insert(id) {
            s.unique_files += 1;
            if let Some(total) = s.allocated_bytes.checked_add(allocated) {
                s.allocated_bytes = total;
            } else {
                s.errors += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_names_but_deduplicates_allocations_by_the_full_id() {
        let mut counter = Counter::default();
        counter.record_file(7, 100, 4096);
        counter.record_file(7, 100, 4096);
        counter.record_file(7 + (1 << 100), 100, 4096);
        assert_eq!(
            counter.summary,
            Summary {
                files: 3,
                unique_files: 2,
                logical_bytes: 300,
                allocated_bytes: 8192,
                ..Summary::default()
            }
        );
    }

    #[test]
    fn oversized_totals_are_incomplete_instead_of_wrapping() {
        let mut counter = Counter::default();
        counter.record_file(1, u64::MAX, 4096);
        counter.record_file(2, 1, 4096);
        assert_eq!(counter.summary.errors, 1);
        assert_eq!(counter.summary.logical_bytes, u64::MAX);
        assert_eq!(counter.summary.allocated_bytes, 8192);
    }
}
