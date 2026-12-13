//! A missing Bun permits a manually selected move to Trash only for a
//! recognizable, unshared default cache. A broken installation, customized
//! location or unknown layout stays guidance-only.
use super::*;
use std::{env, fs, io, sync::atomic::AtomicBool};

const ID: &str = "cache:bun";
const CACHE: &str = ".bun/install/cache";
const MANIFEST_LIMIT: usize = 1 << 20;

/// The executor calls this right before each step. This action is distinct
/// from the native tool adapter. Never dispatch a legacy delete fallback.
pub(crate) fn fallback_still_safe(index: &Index, item: &Item) -> bool {
    if item.id != ID {
        return true;
    }
    if matches!(item.action, Action::Command { .. }) {
        return true;
    }
    if item.tier != Tier::Yours
        || item.preselected
        || !matches!(&item.action,Action::Trash{path} if Some(path)==item.path.as_ref())
    {
        return false;
    }
    let ctx = Context::new(index, 30, false, false, 0);
    let Some(cache) = ctx.node(&index.root.join(CACHE)) else {
        return false;
    };
    if item.path.as_deref() != cache.path.to_str()
        || item
            .target
            .as_ref()
            .is_none_or(|old| candidate(&ctx, cache).as_ref() != Some(old))
    {
        return false;
    }
    let Ok(fresh) = smd_platform::index(&cache.path, 1, &AtomicBool::new(false)) else {
        return false;
    };
    fresh.volume_id == index.volume_id
        && fresh.summary.skipped == 0
        && fresh.summary.errors == 0
        && fresh.entries.iter().eq(ctx.below(&cache.path))
        && bun_absent(&index.root)
}

pub(super) fn offer(ctx: &Context<'_>, row: &mut Item) -> bool {
    if row.id != ID {
        return false;
    }
    let Some(cache) = ctx.node(&ctx.index.root.join(CACHE)) else {
        return false;
    };
    if row.path.as_deref() != cache.path.to_str() {
        return false;
    }
    let Some(proof) = candidate(ctx, cache) else {
        return false;
    };
    ctx.trash(row, cache);
    if row.tier != Tier::Yours {
        return false;
    }
    row.preselected = false;
    row.reason=ctx.t(
        "未找到 Bun。仅手动回收经核验的默认缓存，保留项目和其他缓存。",
        "Bun was not found. Manually recycle the verified default cache only. Keep projects and other caches.",
    ).into();
    row.target = Some(proof);
    true
}

fn candidate(ctx: &Context<'_>, cache: &Node) -> Option<serde_json::Value> {
    let root = &ctx.index.root;
    if ctx.external
        || root != directories::BaseDirs::new()?.home_dir()
        || !cache.is_dir
        || cache.path != root.join(CACHE)
        || !ctx.can_act(cache)
        || !bun_absent(root)
        || !valid_layout(ctx, cache)
    {
        return None;
    }
    let id = |p: &Path| {
        let n = ctx.node(p)?;
        if !n.is_dir
            || n.id == 0
            || smd_platform::fingerprint(p).ok()? != (ctx.index.volume_id.clone(), n.id)
        {
            return None;
        }
        Some(format!("{:032x}", n.id))
    };
    let path = cache.path.to_str()?;
    Some(serde_json::json!({"bunCacheDelete":{
        "path":path,"real":path,
        "folder":{"volume":ctx.index.volume_id,"id":id(&cache.path)?},
        "install":id(cache.path.parent()?)?,"base":id(&root.join(".bun"))?
    }}))
}

#[derive(serde::Deserialize)]
struct Manifest {
    name: String,
    version: String,
}

// Bun's documented layout is name@version/package.json. This conservative
// subset deliberately excludes scope directories, version aliases, archives,
// unrecognized package payloads and links to installed dependencies.
fn valid_package(ctx: &Context<'_>, path: &Path) -> bool {
    let Some((package, version)) = name(path).split_once('@') else {
        return false;
    };
    if package.is_empty()
        || package.len() > 214
        || package.starts_with(['.', '-', '_'])
        || !package
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_.".contains(&c))
        || semver::Version::parse(version).is_err()
    {
        return false;
    }
    let Some(manifest) = ctx.node(&path.join("package.json")) else {
        return false;
    };
    if manifest.logical == 0 || manifest.logical > MANIFEST_LIMIT as u64 {
        return false;
    }
    let Some(raw) = ctx.read(manifest, MANIFEST_LIMIT) else {
        return false;
    };
    raw.len() as u64 == manifest.logical
        && serde_json::from_slice::<Manifest>(&raw)
            .is_ok_and(|m| m.name == package && m.version == version)
}

fn payload(path: &Path, dir: bool) -> bool {
    let Some(first) = path.iter().next().and_then(|s| s.to_str()) else {
        return false;
    };
    let top = path.components().count() == 1;
    if !path.iter().all(|s| {
        s.to_str().is_some_and(|p| {
            !p.starts_with('.')
                && p.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        })
    }) {
        return false;
    }
    if !top || dir {
        if !matches!(
            first,
            "dist" | "lib" | "src" | "types" | "bin" | "build" | "esm" | "cjs"
        ) {
            return false;
        }
        if dir {
            return true;
        }
    }
    let file = name(path);
    if top {
        return matches!(
            file,
            "package.json"
                | "LICENSE"
                | "LICENSE.md"
                | "README"
                | "README.md"
                | "CHANGELOG.md"
                | "index.js"
                | "index.cjs"
                | "index.mjs"
                | "index.d.ts"
        );
    }
    matches!(
        ext(path).as_str(),
        "js" | "cjs" | "mjs" | "jsx" | "ts" | "tsx" | "wasm" | "node" | "css" | "map"
    )
}

fn valid_layout(ctx: &Context<'_>, cache: &Node) -> bool {
    if !cache.is_dir || cache.incomplete || cache.links == 0 {
        return false;
    }
    let mut packages = 0;
    for n in ctx.below(&cache.path) {
        if n.incomplete
            || n.id == 0
            || n.links == 0
            || (!n.is_dir && n.links != 1)
            || !ctx.visible(&n.path)
        {
            return false;
        }
        let Ok(relative) = n.path.strip_prefix(&cache.path) else {
            return false;
        };
        let mut components = relative.components();
        if components.next().is_none() {
            return false;
        }
        let child = components.as_path();
        if child.as_os_str().is_empty() {
            if !n.is_dir || !valid_package(ctx, &n.path) {
                return false;
            }
            packages += 1;
        } else if !payload(child, n.is_dir) {
            return false;
        }
    }
    packages > 0
}

/// Never run anything found here. Even a non-executable file or a dangling
/// link is evidence of an installation, not a reason to reclaim its cache.
fn definitely_missing(path: &Path) -> bool {
    if !path.is_absolute()
        || path
            .components()
            .any(|c| c == std::path::Component::ParentDir)
    {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        {
            return false;
        }
    }
    if !matches!(fs::symlink_metadata(path),Err(e) if e.kind()==io::ErrorKind::NotFound) {
        return false;
    }
    // An inaccessible or broken parent makes the answer uncertain.
    for dir in path.ancestors().skip(1) {
        match fs::symlink_metadata(dir) {
            Ok(m) => {
                return m.is_dir()
                    || (m.is_symlink() && fs::metadata(dir).is_ok_and(|d| d.is_dir()));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        }
    }
    false
}

fn bun_absent(home: &Path) -> bool {
    if [
        "BUN_INSTALL",
        "BUN_INSTALL_CACHE_DIR",
        "BUN_CACHE_DIR",
        "CACHE_DIR",
        "BUN_CONFIG_FILE",
    ]
    .iter()
    .any(|k| env::var_os(k).is_some())
    {
        return false;
    }
    let config = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    if ![
        home.join(".bunfig.toml"),
        home.join("bunfig.toml"),
        config.join(".bunfig.toml"),
    ]
    .iter()
    .all(|path| definitely_missing(path))
    {
        return false;
    }
    let Some(search) = env::var_os("PATH") else {
        return false;
    };
    if search.is_empty() {
        return false;
    }
    let mut paths = env::split_paths(&search).collect::<HashSet<_>>();
    for relative in [
        ".bun/bin",
        "bin",
        ".local/bin",
        "node_modules/.bin",
        ".npm-global/bin",
    ] {
        paths.insert(home.join(relative));
    }
    #[cfg(target_os = "linux")]
    for system in [
        "/bin",
        "/usr/bin",
        "/usr/local/bin",
        "/opt/bun/bin",
        "/snap/bin",
        "/home/linuxbrew/.linuxbrew/bin",
    ] {
        paths.insert(system.into());
    }
    #[cfg(windows)]
    {
        for relative in [
            "scoop/shims",
            "AppData/Roaming/npm",
            "AppData/Local/Microsoft/WindowsApps",
        ] {
            paths.insert(home.join(relative));
        }
        for (key, dir) in [
            ("ProgramFiles", "Bun"),
            ("ProgramData", "chocolatey/bin"),
            ("SystemRoot", "System32"),
        ] {
            let Some(base) = env::var_os(key) else {
                return false;
            };
            paths.insert(PathBuf::from(base).join(dir));
        }
    }
    #[cfg(windows)]
    let candidates = [
        "bun", "bun.exe", "bun.cmd", "bun.ps1", "bun.bat", "bun.com", "bunx.exe",
    ];
    #[cfg(target_os = "linux")]
    let candidates = ["bun", "bunx"];
    paths.iter().all(|dir| {
        dir.is_absolute()
            && candidates
                .iter()
                .all(|exe| definitely_missing(&dir.join(exe)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matches_layout(root: &Path) -> bool {
        let index = smd_platform::index(root, 1, &AtomicBool::new(false)).unwrap();
        let ctx = Context::new(&index, 30, false, false, 0);
        valid_layout(&ctx, ctx.node(&root.join(CACHE)).unwrap())
    }

    #[test]
    fn every_package_must_have_one_matching_name_and_version() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join(CACHE);
        let first = cache.join("one@1.0.0");
        fs::create_dir_all(first.join("dist")).unwrap();
        fs::write(first.join("dist/index.js"), b"test").unwrap();
        let manifest = first.join("package.json");
        assert!(!matches_layout(root.path()));
        for data in [
            r#"{"name":"one","version":"1.1.0"}"#,
            r#"{"name":"two","version":"1.0.0"}"#,
            r#"{"name":"one","name":"one","version":"1.0.0"}"#,
            r#"{"name":"one","version":"1.0.0""#,
        ] {
            fs::write(&manifest, data).unwrap();
            assert!(!matches_layout(root.path()));
        }
        fs::write(&manifest, r#"{"name":"one","version":"1.0.0"}"#).unwrap();
        assert!(matches_layout(root.path()));
        let second = cache.join("two@0.1.0-rc.1");
        fs::create_dir(&second).unwrap();
        let other = second.join("package.json");
        fs::write(&other, r#"{"name":"two","version":"0.1.0"}"#).unwrap();
        assert!(!matches_layout(root.path()));
        fs::write(&other, r#"{"name":"two","version":"0.1.0-rc.1"}"#).unwrap();
        assert!(matches_layout(root.path()));
        fs::hard_link(&other, root.path().join("shared")).unwrap();
        assert!(!matches_layout(root.path()));
    }

    #[test]
    fn unfamiliar_user_files_and_nested_manifests_never_match_a_bundle() {
        for file in [
            "my-work.js",
            "notes.txt",
            "src/.git/HEAD",
            "lib/other/package.json",
            "lib/secret.env",
            "data/other.js",
            "src/素材.mp4",
        ] {
            assert!(!payload(Path::new(file), false), "{file}");
        }
        assert!(!definitely_missing(Path::new("relative/bun")));
    }

    #[test]
    fn legacy_or_incomplete_fallback_targets_never_authorize_execution() {
        let root = tempfile::tempdir().unwrap();
        let cache = root.path().join(CACHE);
        fs::create_dir_all(&cache).unwrap();
        let index = smd_platform::index(root.path(), 1, &AtomicBool::new(false)).unwrap();
        let mut row = Item {
            id: ID.into(),
            path: Some(key(&cache)),
            tier: Tier::Yours,
            action: Action::Trash { path: key(&cache) },
            ..Item::default()
        };
        assert!(!fallback_still_safe(&index, &row));
        row.target = Some(serde_json::json!({"bunCacheDelete":{"path":key(&cache)}}));
        assert!(!fallback_still_safe(&index, &row));
        row.tier = Tier::Regenerable;
        row.action = Action::Delete { path: key(&cache) };
        assert!(!fallback_still_safe(&index, &row));
        row.id = "other".into();
        assert!(fallback_still_safe(&index, &row));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn dangling_tools_and_symlinked_package_payloads_block_fallback() {
        use std::os::unix::fs::symlink;
        let root = tempfile::tempdir().unwrap();
        let package = root.path().join(CACHE).join("one@1.0.0");
        fs::create_dir_all(&package).unwrap();
        fs::write(
            package.join("package.json"),
            r#"{"name":"one","version":"1.0.0"}"#,
        )
        .unwrap();
        symlink(root.path().join("unknown"), package.join("index.js")).unwrap();
        assert!(!matches_layout(root.path()));
        let tool = root.path().join("bun");
        assert!(definitely_missing(&tool));
        symlink(root.path().join("missing"), &tool).unwrap();
        assert!(!definitely_missing(&tool));
    }
}
