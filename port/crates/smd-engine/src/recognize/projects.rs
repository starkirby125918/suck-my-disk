use super::*;

const SMALL: &[&str] = &["__pycache__", ".mypy_cache", ".pytest_cache", ".ruff_cache"];
const JS: &[&str] = &[
    ".next",
    ".nuxt",
    ".turbo",
    ".svelte-kit",
    ".parcel-cache",
    ".angular",
];

#[derive(Default)]
struct Project<'a> {
    outputs: Vec<(&'a Node, Artifact)>,
    small: Vec<&'a Node>,
    newest: i64,
}

struct Artifact {
    label: String,
    restore: Option<&'static str>,
    strong: bool,
}

// A pyvenv.cfg can be copied into any directory. Require a conventional
// environment layout and never classify a nested source tree by this file.
fn venv_layout(ctx: &Context<'_>, dir: &Path) -> bool {
    if !matches!(name(dir), ".venv" | "venv") || !ctx.has(dir, "pyvenv.cfg") {
        return false;
    }
    let mut activation = false;
    let mut packages = false;
    for entry in ctx.below(dir) {
        let Ok(relative) = entry.path.strip_prefix(dir) else {
            return false;
        };
        if entry.incomplete || name(&entry.path) == ".git" || ctx.project_marker(&entry.path) {
            return false;
        }
        if relative.components().count() == 1 {
            match (entry.is_dir, name(relative)) {
                (
                    true,
                    "bin" | "Scripts" | "Lib" | "lib" | "lib64" | "include" | "Include" | "share"
                    | "etc",
                )
                | (false, "pyvenv.cfg" | ".gitignore" | "CACHEDIR.TAG") => {}
                _ => return false,
            }
        }
        activation |= !entry.is_dir
            && (relative == Path::new("bin/activate")
                || relative == Path::new("Scripts/activate.bat"));
        packages |= entry.is_dir
            && name(relative) == "site-packages"
            && (relative.starts_with("lib") || relative.starts_with("Lib"));
    }
    activation && packages
}

fn detect<'a>(
    ctx: &Context<'_>,
    node: &'a Node,
    owner: &Path,
    generic: &mut impl FnMut(&'a Path) -> bool,
) -> Option<Artifact> {
    let p = &node.path;
    let parent = p.parent()?;
    let local = |file| ctx.has(parent, file);
    let inherited = |file| {
        parent
            .ancestors()
            .take_while(|d| d.starts_with(owner))
            .any(|dir| ctx.has(dir, file))
    };
    let mut label = name(p);
    let (restore, strong) = match label {
        "node_modules" if local("package.json") => {
            let command = [
                ("pnpm-lock.yaml", "pnpm install"),
                ("bun.lock", "bun install"),
                ("bun.lockb", "bun install"),
                ("yarn.lock", "yarn install"),
                ("package-lock.json", "npm ci"),
                ("npm-shrinkwrap.json", "npm ci"),
            ]
            .into_iter()
            .find(|(file, _)| inherited(file))
            .map(|(_, cmd)| cmd);
            (Some(command.unwrap_or("npm install")), command.is_some())
        }
        _ if venv_layout(ctx, p) => {
            label = "venv";
            if inherited("uv.lock") {
                (Some("uv sync"), true)
            } else if inherited("poetry.lock") {
                (Some("poetry install"), true)
            } else if inherited("pyproject.toml") {
                (Some("uv sync"), false)
            } else {
                (
                    Some(if cfg!(windows) {
                        "py -m venv .venv"
                    } else {
                        "python3 -m venv .venv"
                    }),
                    false,
                )
            }
        }
        "target" if local("Cargo.toml") || local("pom.xml") || ctx.has(p, "CACHEDIR.TAG") => (
            Some(if local("pom.xml") {
                "mvn package"
            } else {
                "cargo build"
            }),
            local("Cargo.toml") || ctx.has(p, "CACHEDIR.TAG"),
        ),
        ".build" if local("Package.swift") => (Some("swift build"), true),
        ".gradle" if local("build.gradle") || local("build.gradle.kts") => (
            Some(if cfg!(windows) {
                "gradlew.bat build"
            } else {
                "./gradlew build"
            }),
            true,
        ),
        ".dart_tool" if local("pubspec.yaml") => (Some("flutter pub get"), true),
        n if JS.contains(&n) && local("package.json") => (Some("npm run build"), true),
        "build" | "dist" | "out"
            if ctx.git.contains(owner)
                && [
                    "package.json",
                    "CMakeLists.txt",
                    "setup.py",
                    "pyproject.toml",
                    "build.gradle",
                    "build.gradle.kts",
                ]
                .into_iter()
                .any(local) =>
        {
            if !generic(p) {
                return None;
            }
            (local("package.json").then_some("npm run build"), false)
        }
        _ => return None,
    };
    Some(Artifact {
        label: label.into(),
        restore,
        strong,
    })
}

fn excluded(ctx: &Context<'_>, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(&ctx.index.root) else {
        return true;
    };
    relative
        .iter()
        .next()
        .and_then(|s| s.to_str())
        .is_some_and(|part| {
            (part.starts_with('.')
                && (ctx.external
                    || !ctx.project_marker(&ctx.index.root)
                    || !(part == ".venv"
                        || part == ".build"
                        || part == ".gradle"
                        || part == ".dart_tool"
                        || SMALL.contains(&part)
                        || JS.contains(&part))))
                || matches!(
                    part,
                    "Library" | "AppData" | "Program Files" | "Program Files (x86)"
                )
        })
        || path.ends_with("bun/install/global")
        || path.ends_with(".bun/install/global")
        || !ctx.visible_relative(relative)
}

// Use local timestamps, Git activity, and cd targets parsed from local history. Prompts and commands are never retained.
// A more recent agent directory may veto a stale classification, never justify one.
fn activity<'a>(
    ctx: &'a Context<'_>,
    project: &Path,
    newest: i64,
    signals: &activity::ActivitySignals,
) -> (i64, &'a str) {
    let mut result = (newest, ctx.t("文件改动", "File changes"));
    if let Some(git) = ctx.node(&project.join(".git"))
        && git.modified > result.0
    {
        result = (git.modified, "Git");
    }
    if !ctx.external
        && let Some(path) = project.to_str()
    {
        let encoded = path
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>();
        for (base, source) in [
            (".claude/projects", "Claude Code"),
            (".pi/agent/sessions", "pi"),
        ] {
            let dir = ctx.index.root.join(base);
            for folder in [encoded.as_str(), encoded.trim_matches('-')] {
                if let Some(n) = ctx.node(&dir.join(folder))
                    && n.modified > result.0
                {
                    result = (n.modified, source);
                }
            }
        }
    }
    if let Some((stamp, source)) = signals.latest(project)
        && stamp > result.0
    {
        result = (stamp, source);
    }
    result
}

fn row(
    ctx: &Context<'_>,
    n: &Node,
    artifact: Artifact,
    sleeping: bool,
    allowed: bool,
) -> Option<Item> {
    if n.bytes < MB {
        return None;
    }
    let mut shared = false;
    for sub in ctx.below(&n.path) {
        if name(&sub.path) == ".git"
            || (!sub.is_dir
                && known_ext(
                    &sub.path,
                    &[
                        "mp4", "mov", "mkv", "webm", "wav", "flac", "mp3", "exr", "dpx",
                    ],
                )
                .is_some())
        {
            return None;
        }
        shared |= !sub.is_dir && sub.links != 1;
    }
    let mut row = item(
        format!("art:{}", key(&n.path)),
        artifact.label,
        n,
        ctx.t(
            "项目生成的依赖或构建产物",
            "Project dependencies or build output",
        ),
    );
    row.restore = artifact.restore.map(str::to_owned);
    let recent = !ctx.old(n.modified, 7);
    if !artifact.strong {
        row.warnings.push(
            ctx.t(
                "缺少锁文件或完整重建依据",
                "Missing lockfile or incomplete rebuild evidence",
            )
            .into(),
        );
    }
    if recent {
        row.warnings.push(
            ctx.t(
                "最近一周有改动或时间未知",
                "Changed within seven days or time unknown",
            )
            .into(),
        );
    }
    if shared {
        row.warnings.push(
            ctx.t("与其他文件共享数据", "Data is shared with other files")
                .into(),
        );
    }
    if allowed {
        row.tier = Tier::Regenerable;
        row.action = Action::Delete { path: key(&n.path) };
        row.preselected =
            artifact.strong && sleeping && !recent && !shared && row.restore.is_some();
        row.estimate_is_lower_bound = true;
    } else {
        row.warnings.push(
            ctx.t(
                "扫描不完整、受保护或无法排除 Git 跟踪",
                "Incomplete scan, protected path or Git status uncertain",
            )
            .into(),
        );
    }
    Some(row)
}

fn small_caches(ctx: &Context<'_>, root: &Path, nodes: &[&Node]) -> Option<Item> {
    let bytes = nodes
        .iter()
        .fold(0u64, |sum, n| sum.saturating_add(n.bytes));
    if bytes < 1 << 20 {
        return None;
    }
    let mut row = Item {
        id: format!("pycache:{}", key(root)),
        label: format!("{} ×{}", ctx.t("Python 缓存", "Python caches"), nodes.len()),
        bytes,
        reason: ctx
            .t(
                "Python 工具在需要时重建缓存",
                "Python tools recreate these caches on demand",
            )
            .into(),
        ..Item::default()
    };
    if nodes
        .iter()
        .all(|n| ctx.can_act(n) && !ctx.below(&n.path).any(|child| name(&child.path) == ".git"))
    {
        row.tier = Tier::Regenerable;
        row.action = Action::DeleteAll {
            paths: nodes.iter().map(|n| key(&n.path)).collect(),
        };
        row.estimate_is_lower_bound = true;
    }
    Some(row)
}

fn collect<'a>(
    ctx: &Context<'a>,
    mut generic: impl FnMut(&'a Path) -> bool,
) -> Vec<(&'a Path, Project<'a>)> {
    // Index paths are sorted by native components. Once we reach an artifact,
    // skip its whole range to avoid creating projects from vendored manifests.
    // Native path order keeps every project subtree contiguous. Save indices
    // of enclosing projects so a file never has to look up all its ancestors.
    let mut projects = Vec::<(&Path, Project)>::new();
    let mut active = Vec::<usize>::new();
    let root = ctx.index.root.as_path();
    if !ctx.external && ctx.project_marker(root) {
        active.push(0);
        projects.push((root, Project::default()));
    }
    let mut skip = None::<&Path>;
    for n in &ctx.index.entries {
        let path = n.path.as_path();
        if skip.is_some_and(|p| path.starts_with(p)) {
            continue;
        }
        skip = None;
        while active
            .last()
            .is_some_and(|&i| !path.starts_with(projects[i].0))
        {
            active.pop();
        }
        let owner = active.last().copied();
        if !n.is_dir && owner.is_none() {
            continue;
        }
        if excluded(ctx, path) {
            if n.is_dir {
                skip = Some(path);
            }
            continue;
        }
        if n.is_dir
            && let Some(i) = owner
        {
            let (p, project) = &mut projects[i];
            if SMALL.contains(&name(path)) {
                project.small.push(n);
                skip = Some(path);
                continue;
            }
            if let Some(art) = detect(ctx, n, p, &mut generic) {
                project.outputs.push((n, art));
                skip = Some(path);
                continue;
            }
        }
        if n.is_dir && (ctx.git.contains(path) || (owner.is_none() && ctx.project_marker(path))) {
            active.push(projects.len());
            projects.push((path, Project::default()));
        } else if !n.is_dir
            && let Some(owner) = owner
        {
            let project = &mut projects[owner].1;
            project.newest = project.newest.max(n.modified);
        }
    }
    projects
}

pub(super) fn recognize(ctx: &Context<'_>) -> Vec<Thing> {
    // Skip tentative build directories exactly like other artifacts. If any
    // isn't ignored and untracked, replay with its subtree visible: it may
    // contain newer source files, nested projects or different artifacts.
    let mut pending = Vec::new();
    let mut projects = collect(ctx, |p| {
        pending.push(p);
        true
    });
    if !pending.is_empty() {
        let ignored = crate::guard::untracked(pending.iter().copied(), true);
        if ignored.len() != pending.len() {
            projects = collect(ctx, |p| {
                if pending.binary_search(&p).is_ok() {
                    ignored.contains(p)
                } else {
                    crate::guard::git_ignored(p) && !crate::guard::git_tracked(p)
                }
            });
        }
    }
    let candidates = projects
        .iter()
        .flat_map(|(_, project)| &project.outputs)
        .filter(|(n, _)| n.bytes >= MB && ctx.action_candidate(n))
        .map(|(n, _)| n.path.as_path());
    let allowed = crate::guard::untracked(candidates, false);
    let signals = activity::ActivitySignals::load(ctx);
    let mut output = Vec::new();
    for (path, project) in projects {
        if project.outputs.is_empty() && project.small.is_empty() {
            continue;
        }
        let (stamp, source) = activity(ctx, path, project.newest, &signals);
        let sleeping = ctx.old(stamp, ctx.days)
            && project.newest > 0
            && ctx.index.summary.errors == 0
            && ctx.node(path).is_none_or(|project| !project.incomplete);
        let mut items = project
            .outputs
            .into_iter()
            .filter_map(|(node, art)| {
                row(
                    ctx,
                    node,
                    art,
                    sleeping,
                    allowed.contains(node.path.as_path()),
                )
            })
            .collect::<Vec<_>>();
        items.extend(small_caches(ctx, path, &project.small));
        if items
            .iter()
            .fold(0u64, |sum, i| sum.saturating_add(i.bytes))
            < 20 * MB
        {
            continue;
        }
        let size = ctx
            .node(path)
            .map_or(ctx.index.summary.allocated_bytes, |n| n.bytes);
        let mut t = thing(
            "project",
            format!("project:{}", key(path)),
            display(path),
            Some(path),
            size,
            items,
        );
        if stamp > 0 {
            t.last_active = Some(iso_time(stamp));
            t.activity_source = Some(source.into());
        }
        t.detail = Some(
            if sleeping {
                ctx.t(
                    "仅按文件时间判断为休眠",
                    "Inactive according to file timestamps",
                )
            } else {
                ctx.t(
                    "近期有活动或证据不足",
                    "Recently active or insufficient evidence",
                )
            }
            .into(),
        );
        output.push(t);
    }
    order(&mut output);
    output
}
