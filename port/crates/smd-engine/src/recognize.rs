//! Read-only recognition over a single rooted index. Never infer permission
//! to run a program or remove data from a pathname or file extension alone.
use crate::model::*;
use smd_core::{Index, Node};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

mod activity;
mod browser;
mod bun_fallback;
mod caches;
mod catalog;
mod large;
mod media;
mod projects;
pub use browser::browser_sql;
pub(crate) use bun_fallback::fallback_still_safe;

pub(crate) fn verified_browser_item(index: &Index, id: &str) -> Option<Item> {
    let context = Context::new(index, 30, false, false, 0);
    browser::recognize(&context)
        .into_iter()
        .flat_map(|profile| profile.items)
        .find(|row| row.id == id)
}

const MB: u64 = 1_000_000;
const DAY: i64 = 86_400;

fn name(path: &Path) -> &str {
    path.file_name().and_then(|s| s.to_str()).unwrap_or("")
}

fn ext(path: &Path) -> String {
    path.extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn known_ext(path: &Path, choices: &'static [&'static str]) -> Option<&'static str> {
    let suffix = path.extension()?.to_str()?;
    choices
        .iter()
        .copied()
        .find(|choice| choice.eq_ignore_ascii_case(suffix))
}

fn protected(name: &str) -> bool {
    matches!(
        name,
        ".ssh"
            | ".aws"
            | ".dsh"
            | ".git"
            | ".kube"
            | ".gnupg"
            | ".password-store"
            | ".trash"
            | "$recycle.bin"
            | "onedrive"
            | "dropbox"
            | "google drive"
            | "icloud drive"
            | "system volume information"
            | "windows"
            | "programdata"
            | "system32"
    ) || name.starts_with("onedrive - ")
        || name.starts_with(".trash-")
        || matches!(
            name.rsplit('.').next(),
            Some("photoslibrary" | "musiclibrary" | "tvlibrary" | "imovielibrary" | "fcpbundle")
        )
}

fn protected_path(path: &Path) -> bool {
    path.iter().any(|part| {
        part.to_str().is_some_and(|s| {
            if s.bytes().any(|b| b.is_ascii_uppercase()) {
                protected(&s.to_ascii_lowercase())
            } else {
                protected(s)
            }
        })
    })
}

struct Context<'a> {
    index: &'a Index,
    days: u32,
    zh: bool,
    external: bool,
    protected_root: bool,
    now: i64,
    /// A manifest or .git marker can be smaller than a displayed file node.
    manifests: HashSet<&'a Path>,
    git: HashSet<&'a Path>,
}

impl<'a> Context<'a> {
    fn new(index: &'a Index, days: u32, zh: bool, external: bool, now: i64) -> Self {
        let mut manifests = HashSet::new();
        let mut git = HashSet::new();
        for node in &index.entries {
            let file = name(&node.path);
            let marker = file == ".git"
                || (!node.is_dir
                    && matches!(
                        file,
                        "package.json"
                            | "pyproject.toml"
                            | "Cargo.toml"
                            | "go.mod"
                            | "Package.swift"
                            | "pom.xml"
                            | "build.gradle"
                            | "build.gradle.kts"
                            | "setup.py"
                            | "Gemfile"
                            | "pubspec.yaml"
                            | "CMakeLists.txt"
                    ))
                || (node.is_dir && file.ends_with(".xcodeproj"));
            if marker && let Some(parent) = node.path.parent() {
                manifests.insert(parent);
                if file == ".git" {
                    git.insert(parent);
                }
            }
        }
        Self {
            index,
            days,
            zh,
            external,
            protected_root: protected_path(&index.root),
            now,
            manifests,
            git,
        }
    }

    fn t<'b>(&self, zh: &'b str, en: &'b str) -> &'b str {
        if self.zh { zh } else { en }
    }

    fn node(&self, path: &Path) -> Option<&'a Node> {
        let items = &self.index.entries;
        items
            .binary_search_by(|n| n.path.as_path().cmp(path))
            .ok()
            .map(|i| &items[i])
    }

    // All descendants form a contiguous range in native path order.
    fn below<'b>(&'b self, dir: &'b Path) -> impl Iterator<Item = &'a Node> + 'b {
        let items = &self.index.entries;
        let start = items.partition_point(|n| n.path.as_path() <= dir);
        items[start..]
            .iter()
            .take_while(move |n| n.path.starts_with(dir))
    }

    fn visible(&self, path: &Path) -> bool {
        path.strip_prefix(&self.index.root)
            .is_ok_and(|rel| self.visible_relative(rel))
    }

    fn visible_relative(&self, rel: &Path) -> bool {
        if self.protected_root || rel.starts_with(".local/share/Trash") {
            return false;
        }
        if self.external
            && rel
                .iter()
                .next()
                .is_some_and(|s| s.as_encoded_bytes().starts_with(b"."))
        {
            return false;
        }
        !protected_path(rel)
    }

    fn project_marker(&self, path: &Path) -> bool {
        self.manifests.contains(path)
    }

    fn has(&self, dir: &Path, file: &str) -> bool {
        self.node(&dir.join(file)).is_some_and(|n| !n.is_dir)
    }

    fn old(&self, stamp: i64, days: u32) -> bool {
        stamp > 0 && self.now.saturating_sub(stamp) >= i64::from(days) * DAY
    }

    fn read(&self, node: &Node, limit: usize) -> Option<Vec<u8>> {
        if node.is_dir || node.links != 1 || node.incomplete || !self.visible(&node.path) {
            return None;
        }
        smd_platform::read_prefix(self.index, node, limit).ok()
    }
}

fn key(path: &Path) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write;
    path.to_str().map(str::to_owned).unwrap_or_else(|| {
        let mut key = String::from("raw-");
        for byte in Sha256::digest(path.as_os_str().as_encoded_bytes()) {
            write!(key, "{byte:02x}").expect("write to String");
        }
        key
    })
}

fn display(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn order(things: &mut [Thing]) {
    for t in things.iter_mut() {
        t.items
            .sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.id.cmp(&b.id)));
    }
    things.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.id.cmp(&b.id)));
}

fn thing(
    kind: &str,
    id: String,
    title: impl Into<String>,
    path: Option<&Path>,
    bytes: u64,
    items: Vec<Item>,
) -> Thing {
    Thing {
        id,
        kind: kind.to_owned(),
        title: title.into(),
        path: path.and_then(Path::to_str).map(str::to_owned),
        bytes,
        items,
        ..Thing::default()
    }
}

fn item(id: String, label: impl Into<String>, node: &Node, reason: impl Into<String>) -> Item {
    Item {
        id,
        label: label.into(),
        path: node.path.to_str().map(str::to_owned),
        bytes: node.bytes,
        reason: reason.into(),
        ..Item::default()
    }
}

impl Context<'_> {
    fn action_candidate(&self, node: &Node) -> bool {
        !node.incomplete
            && self.visible(&node.path)
            && node
                .path
                .to_str()
                .is_some_and(|s| !s.chars().any(char::is_control))
            && !crate::guard::denied(&node.path)
    }

    fn can_act(&self, node: &Node) -> bool {
        self.action_candidate(node) && !crate::guard::git_tracked(&node.path)
    }

    fn trash(&self, item: &mut Item, node: &Node) {
        if let Some(path) = node.path.to_str()
            && self.can_act(node)
        {
            item.tier = Tier::Yours;
            item.action = Action::Trash {
                path: path.to_owned(),
            };
            item.restore = Some(self.t("从回收站还原", "Restore from the Trash").into());
            item.warnings.push(
                self.t(
                    "清空回收站后才可能释放空间",
                    "Space may be freed only after emptying the Trash",
                )
                .into(),
            );
            if !self.old(node.modified, 7) {
                item.warnings.push(
                    self.t(
                        "最近有改动，请先确认不再使用",
                        "Recently changed. Check that you are finished with it.",
                    )
                    .into(),
                );
            }
        }
    }
}

fn recognize_scope(ctx: &Context<'_>) -> Vec<Thing> {
    let mut all = projects::recognize(ctx);
    all.extend(media::recognize(ctx));
    if !ctx.external {
        let mut caches = caches::recognize(ctx, &all);
        for row in caches.iter_mut().flat_map(|t| &mut t.items) {
            if matches!(row.action, Action::Command { .. } | Action::Compound { .. })
                && !crate::tools::available(row, &ctx.index.root)
            {
                if bun_fallback::offer(ctx, row) {
                    continue;
                }
                if caches::manual_fallback(ctx, row) {
                    continue;
                }
                row.action = Action::None;
                row.tier = Tier::Guide;
                row.target = None;
                row.covers.clear();
                row.preselected = false;
                row.reason = ctx
                    .t(
                        "无法验证清理工具或限制写入范围，请在原工具中检查缓存",
                        "Tool identity or write scope unavailable. Review the cache in its own tool.",
                    )
                    .into();
            }
        }
        all.extend(caches);
        all.extend(catalog::models(ctx));
        all.extend(catalog::app_data(ctx));
        all.extend(catalog::system(ctx));
        all.extend(catalog::apps(ctx));
        let large = large::recognize(ctx, &all);
        all.extend(large);
        all.extend(browser::recognize(ctx));
    }
    protect_media(&mut all, ctx.zh);
    all
}

/// Whole-volume scans still recognize projects and media across the disk. When
/// the scanned volume contains the current user's home, that subtree also gets
/// the normal home categories from the same index. Other users' profiles are
/// never borrowed, and a removable volume without the running user's home stays
/// projects-and-media only, matching the parent app.
fn recognize_with_home(
    index: &Index,
    days: u32,
    zh: bool,
    external: bool,
    home: Option<&Path>,
) -> Vec<Thing> {
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    let ctx = Context::new(index, days, zh, external, now);
    let mut all = recognize_scope(&ctx);
    if external
        && let Some(home) = home
        && let Ok(relative) = home.strip_prefix(&index.root)
        && !relative.as_os_str().is_empty()
        && index
            .entries
            .binary_search_by(|node| node.path.as_path().cmp(home))
            .is_ok_and(|at| index.entries[at].is_dir)
    {
        let mut view = index.clone();
        view.root = home.to_path_buf();
        view.entries.retain(|node| node.path.starts_with(home));
        let scoped = Context::new(&view, days, zh, false, now);
        // Keep one volume-wide coverage row from the original index. The home
        // view must not report its inherited volume totals as a separate scope.
        all.extend(catalog::system(&ctx));
        all.extend(
            recognize_scope(&scoped)
                .into_iter()
                .filter(|thing| !matches!(thing.kind.as_str(), "project" | "media" | "system")),
        );
    }
    all
}

pub fn recognize(index: &Index, days: u32, zh: bool, external: bool) -> Vec<Thing> {
    let home = directories::BaseDirs::new().map(|dirs| dirs.home_dir().to_path_buf());
    recognize_with_home(index, days, zh, external, home.as_deref())
}

// A folder identified as a build or cache can itself contain a render.
// A guide-only media row still protects the enclosing folder.
fn protect_media(things: &mut [Thing], zh: bool) {
    let media = things
        .iter()
        .filter(|t| t.kind == "media")
        .flat_map(|t| &t.items)
        .filter_map(|i| i.path.as_ref().map(PathBuf::from))
        .collect::<Vec<_>>();
    if media.is_empty() {
        return;
    }
    fn overlaps(action: &Action, frame: &Path) -> bool {
        match action {
            Action::Delete { path } | Action::Trash { path } => frame.starts_with(path),
            Action::DeleteAll { paths } => paths.iter().any(|p| frame.starts_with(p)),
            Action::Compound { actions } => actions.iter().any(|a| overlaps(a, frame)),
            _ => false,
        }
    }
    for row in things
        .iter_mut()
        .filter(|t| t.kind != "media")
        .flat_map(|t| &mut t.items)
    {
        if row.tier != Tier::Guide
            && media.iter().any(|f| {
                overlaps(&row.action, f) || row.path.as_ref().is_some_and(|p| f.starts_with(p))
            })
        {
            row.tier = Tier::Guide;
            row.preselected = false;
            row.action = Action::None;
            row.target = None;
            row.estimate = 0;
            row.covers.clear();
            row.reason = if zh {
                "内含渲染帧，请单独核对素材"
            } else {
                "Contains a frame sequence. Review the media separately."
            }
            .into();
        }
    }
}

#[cfg(test)]
mod tests;
