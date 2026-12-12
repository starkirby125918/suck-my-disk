//! Cache paths are nominated by an exact application identity. The second
//! pass rejects all ambiguous claims before issuing a single cleanup row.
use super::*;

struct Claim<'a> {
    program: String,
    roots: Vec<&'a Node>,
}

fn allowed(program: &str) -> bool {
    program.len() >= 3
        && program.len() <= 128
        && !program.starts_with(['.', '-'])
        && program
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -._".contains(&b))
        && !matches!(
            program,
            "app"
                | "application"
                | "data"
                | "cache"
                | "default"
                | "config"
                | "programs"
                | "common"
                | "shared"
                | "system"
                | "settings"
                | "logs"
                | "helper"
                | "setup"
                | "installer"
                | "updater"
                | "uninstall"
                | "chrome"
                | "chromium"
                | "firefox"
                | "msedge"
                | "brave"
                | "vivaldi"
                | "zen"
                | "opera"
                | "suckmydisk"
                | "python"
                | "python3"
                | "java"
                | "electron"
                | "node"
                | "env"
                | "flatpak"
                | "bash"
                | "cmd"
                | "powershell"
        )
}

fn chromium_file(name: &str) -> bool {
    if matches!(name, "index" | "data_0" | "data_1" | "data_2" | "data_3") {
        return true;
    }
    if let Some(hash) = name.strip_prefix("f_") {
        return hash.len() == 6 && hash.bytes().all(|c| c.is_ascii_hexdigit());
    }
    name.split_once('_').is_some_and(|(hash, suffix)| {
        hash.len() == 16
            && hash.bytes().all(|b| b.is_ascii_hexdigit())
            && matches!(suffix, "0" | "1" | "s")
    })
}

// A generic "Cache" name alone proves nothing. Require a Chromium disk
// cache index and a known file layout. Never include user data or settings.
fn verified_cache(ctx: &Context<'_>, dir: &Node) -> bool {
    if !dir.is_dir || dir.bytes == 0 || !ctx.can_act(dir) {
        return false;
    }
    let mut has_index = false;
    for n in ctx.below(&dir.path) {
        if n.incomplete || !ctx.visible(&n.path) || crate::guard::denied(&n.path) {
            return false;
        }
        let Ok(rel) = n.path.strip_prefix(&dir.path) else {
            return false;
        };
        let Some(parent) = rel.parent() else {
            return false;
        };
        let ordinary = parent.as_os_str().is_empty()
            || matches!(parent.to_str(), Some("Cache_Data" | "js" | "wasm"));
        let label = name(&n.path);
        if n.is_dir {
            if !((ordinary && label == "index-dir")
                || (parent.as_os_str().is_empty() && matches!(label, "Cache_Data" | "js" | "wasm")))
            {
                return false;
            }
            continue;
        }
        if n.links != 1 {
            return false;
        }
        if ordinary && chromium_file(label) {
            has_index |= label == "index";
        } else if parent.ends_with("index-dir") && label == "the-real-index" {
            has_index = true;
        } else {
            return false;
        }
    }
    has_index
}

fn desktop(ctx: &Context<'_>, path: &Path) -> Option<(String, Vec<PathBuf>)> {
    if !path.parent()?.ends_with(".local/share/applications") {
        return None;
    }
    let id = path.file_stem()?.to_str()?;
    let parts = id.split('.').collect::<Vec<_>>();
    if parts.len() < 3
        || parts.iter().any(|s| {
            s.is_empty()
                || !s
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        })
    {
        return None;
    }
    let launcher = ctx.node(path)?;
    if launcher.logical > 65536 {
        return None;
    }
    let bytes = ctx.read(launcher, 65536)?;
    let mut exec = None;
    for line in std::str::from_utf8(&bytes)
        .ok()?
        .lines()
        .skip_while(|s| s.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|s| !s.starts_with('['))
    {
        if let Some(value) = line.strip_prefix("Exec=")
            && exec.replace(value).is_some()
        {
            return None;
        }
    }
    // Only inspect the executable token. No shell expansion or argument evaluation.
    let command = exec?.split_ascii_whitespace().next()?;
    let program = name(Path::new(command)).to_ascii_lowercase();
    if !allowed(&program) || !parts.last()?.eq_ignore_ascii_case(&program) {
        return None;
    }
    let root = &ctx.index.root;
    Some((
        program,
        vec![
            root.join(".cache").join(id),
            root.join(".config").join(id),
            root.join(".var/app").join(id).join("cache"),
        ],
    ))
}

fn portable(ctx: &Context<'_>, path: &Path) -> Option<(String, Vec<PathBuf>)> {
    let stem = path.file_stem()?.to_str()?;
    let program = stem.to_ascii_lowercase();
    if !allowed(&program)
        || !ctx
            .node(path)
            .is_some_and(|n| !n.is_dir && n.links == 1 && !n.incomplete)
    {
        return None;
    }
    let sibling = |suffix: &str| {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        PathBuf::from(side)
    };
    let mut bases = Vec::new();
    for base in [
        sibling(".config"),
        sibling(".home").join(".config"),
        sibling(".home").join(".cache"),
    ] {
        bases.push(base.join(stem));
        if stem != program {
            bases.push(base.join(&program));
        }
    }
    Some((program, bases))
}

fn windows_user(ctx: &Context<'_>, path: &Path) -> Option<(String, Vec<PathBuf>)> {
    let programs = ctx.index.root.join("AppData/Local/Programs");
    if path.parent() != Some(&programs) {
        return None;
    }
    let folder = name(path);
    let (binary, profile) = match folder {
        "Microsoft VS Code" => ("Code", "Code"),
        "Microsoft VS Code Insiders" => ("Code - Insiders", "Code - Insiders"),
        _ => (folder, folder),
    };
    let program = binary.to_ascii_lowercase();
    if !allowed(&program) {
        return None;
    }
    let expected = format!("{binary}.exe");
    let mut main = ctx.below(path).filter(|n| {
        !n.is_dir && n.path.parent() == Some(path) && name(&n.path).eq_ignore_ascii_case(&expected)
    });
    let primary = main.next()?;
    if primary.links != 1 || primary.incomplete || main.next().is_some() {
        return None;
    }
    let mut bases = Vec::new();
    for parent in ["AppData/Roaming", "AppData/Local"] {
        let parent = ctx.index.root.join(parent);
        for candidate in [profile, &profile.to_ascii_lowercase()] {
            let dir = parent.join(candidate);
            if (ctx.has(&dir, "Preferences") || ctx.has(&dir, "Local State"))
                && !bases.contains(&dir)
            {
                bases.push(dir);
            }
        }
    }
    Some((program, bases))
}

fn claim<'a>(ctx: &Context<'a>, t: &Thing) -> Option<Claim<'a>> {
    let path = Path::new(t.path.as_deref()?);
    let node = ctx.node(path)?;
    if node.incomplete || t.items.first()?.app.is_none() {
        return None;
    }
    let (program, bases) = match ext(path).as_str() {
        "desktop" => desktop(ctx, path)?,
        "appimage" => portable(ctx, path)?,
        _ if node.is_dir => windows_user(ctx, path)?,
        _ => return None,
    };
    let mut roots = Vec::new();
    for base in bases {
        if !ctx.node(&base).is_some_and(|n| n.is_dir && !n.incomplete) {
            continue;
        }
        for sub in [
            "Cache",
            "GPUCache",
            "Code Cache",
            "DawnCache",
            "DawnGraphiteCache",
            "DawnWebGPUCache",
            "GrShaderCache",
            "ShaderCache",
        ] {
            if let Some(cache) = ctx.node(&base.join(sub))
                && verified_cache(ctx, cache)
            {
                roots.push(cache);
            }
        }
    }
    Some(Claim { program, roots })
}

pub(super) fn attach(ctx: &Context<'_>, apps: &mut [Thing]) {
    let mut programs = HashMap::<String, usize>::new();
    let mut owners = HashMap::<u128, usize>::new();
    let claims = apps
        .iter()
        .map(|t| {
            let claim = claim(ctx, t)?;
            *programs.entry(claim.program.clone()).or_default() += 1;
            for dir in &claim.roots {
                *owners.entry(dir.id).or_default() += 1;
            }
            Some(claim)
        })
        .collect::<Vec<_>>();
    for (app, claim) in apps.iter_mut().zip(claims) {
        let Some(claim) = claim else {
            continue;
        };
        if claim.roots.is_empty()
            || programs[&claim.program] != 1
            || claim.roots.iter().any(|dir| owners[&dir.id] != 1)
        {
            continue;
        }
        let mut paths = Vec::new();
        let mut bytes = 0u64;
        for dir in claim.roots {
            paths.push(key(&dir.path));
            bytes = bytes.saturating_add(dir.bytes);
        }
        let app_path = app.path.as_deref().expect("matched application");
        app.items.push(Item{
            id:format!("apps:caches:{app_path}"),
            label:format!("{} {}",app.title,ctx.t("缓存","caches")),
            bytes,tier:Tier::Regenerable,action:Action::DeleteAll{paths},
            app:Some(claim.program),
            reason:ctx.t("仅回收已核对的浏览引擎缓存，应用、配置和个人文件保留","Recycle verified web engine caches only. Keep the application, settings and personal files.").into(),
            restore:Some(ctx.t("下次启动应用时自动重建","Rebuilt when the application starts again").into()),
            warnings:vec![ctx.t("确认已关闭应用，回收站清空前仍占空间","Close the app first. Files use space until the Trash is emptied.").into()],
            ..Item::default()
        });
        app.bytes = app.bytes.saturating_add(bytes);
    }
}
