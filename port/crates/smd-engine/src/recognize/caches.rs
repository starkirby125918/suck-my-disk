use super::*;

struct Cache {
    id: &'static str,
    label: &'static str,
    roots: &'static [&'static str],
    argv: &'static [&'static str],
}

const CACHES: &[Cache] = &[
    Cache {
        id: "npm",
        label: "npm",
        roots: &[
            ".npm/_cacache",
            "AppData/Local/npm-cache/_cacache",
            "AppData/Roaming/npm-cache/_cacache",
        ],
        argv: &["npm", "cache", "clean", "--force"],
    },
    Cache {
        id: "bun",
        label: "bun",
        roots: &[".bun/install/cache"],
        argv: &["bun", "pm", "cache", "rm"],
    },
    Cache {
        id: "yarn",
        label: "Yarn",
        roots: &[".cache/yarn", "AppData/Local/Yarn/Cache"],
        argv: &["yarn", "cache", "clean"],
    },
    Cache {
        id: "pip",
        label: "pip",
        roots: &[".cache/pip", "AppData/Local/pip/Cache"],
        argv: &["pip", "cache", "purge"],
    },
    Cache {
        id: "cargo-registry",
        label: "Cargo registry",
        roots: &[".cargo/registry"],
        argv: &[],
    },
    Cache {
        id: "puppeteer",
        label: "Puppeteer",
        roots: &[".cache/puppeteer"],
        argv: &[],
    },
    Cache {
        id: "pnpm",
        label: "pnpm",
        roots: &[
            ".local/share/pnpm/store",
            ".pnpm-store",
            "AppData/Local/pnpm/store",
        ],
        argv: &["pnpm", "store", "prune"],
    },
    Cache {
        id: "npx",
        label: "npx",
        roots: &[
            ".npm/_npx",
            "AppData/Local/npm-cache/_npx",
            "AppData/Roaming/npm-cache/_npx",
        ],
        argv: &[],
    },
    Cache {
        id: "uv",
        label: "uv",
        roots: &[".cache/uv", "AppData/Local/uv/cache"],
        argv: &["uv", "cache", "prune"],
    },
];

fn cache_target(ctx: &Context<'_>, n: &Node, kind: &str) -> serde_json::Value {
    let target = if kind == "bun" {
        "bunCache"
    } else {
        "toolCache"
    };
    serde_json::json!({(target):{"path":n.path.to_str(),"real":n.path.to_str(),
        "folder":{"volume":ctx.index.volume_id,"id":format!("{:032x}",n.id)}}})
}

fn command(argv: &[&str]) -> Action {
    Action::Command {
        argv: argv.iter().map(|s| s.to_string()).collect(),
        cwd: None,
    }
}

fn cache_item(ctx: &Context<'_>, cache: &Cache, n: &Node) -> Item {
    let mut row = item(
        format!("cache:{}", cache.id),
        cache.label,
        n,
        ctx.t(
            "按需重新下载。执行前必须由工具再次确认缓存位置",
            "Downloaded again on demand. Verify the tool's current cache location before running.",
        ),
    );
    row.restore = Some(
        ctx.t(
            "下次安装依赖时重新下载",
            "Download dependencies again on the next install",
        )
        .into(),
    );
    if !ctx.old(n.modified, 7) {
        row.warnings.push(
            ctx.t(
                "最近仍在使用或修改时间未知",
                "Recently used or missing modification time",
            )
            .into(),
        );
    }
    if ctx.below(&n.path).any(|sub| !sub.is_dir && sub.links > 1) {
        row.warnings.push(
            ctx.t(
                "缓存与其他目录共享硬链接，释放量取保守下界",
                "Hard links share data with other folders. The estimate is a lower bound.",
            )
            .into(),
        );
    }
    if !cache.argv.is_empty() && ctx.can_act(n) {
        row.tier = Tier::Regenerable;
        row.action = command(cache.argv);
        row.target = Some(cache_target(ctx, n, cache.id));
        row.estimate_is_lower_bound = true;
    } else if cache.argv.is_empty() && is_default_root(ctx, cache.id, n) && ctx.can_act(n) {
        row.tier = Tier::Regenerable;
        row.action = Action::Trash {
            path: n.path.to_str().map(str::to_owned).unwrap_or_default(),
        };
        row.preselected = false;
        row.estimate_is_lower_bound = true;
        row.reason = ctx
            .t(
                "未配置工具清理命令；可手选将此默认缓存目录移入回收站",
                "No tool cleanup command is configured. You may manually recycle this default cache directory.",
            )
            .into();
        row.warnings.push(
            ctx.t(
                "先关闭使用该缓存的程序；清空回收站后才释放空间",
                "Close programs using this cache first; space is freed only after emptying the Trash",
            )
            .into(),
        );
    } else {
        row.reason = ctx
            .t(
                "请使用对应工具检查缓存，未确认可安全自动清理",
                "Inspect this cache with its own tool. Automatic cleanup could not be verified.",
            )
            .into();
    }
    row
}

/// Only the built-in cache locations are eligible for a manual Trash fallback.
/// A location supplied through an environment override may hold unrelated data.
pub(super) fn is_default_root(ctx: &Context<'_>, cache_id: &str, node: &Node) -> bool {
    CACHES
        .iter()
        .find(|cache| cache.id == cache_id)
        .is_some_and(|cache| {
            cache
                .roots
                .iter()
                .any(|root| ctx.index.root.join(root) == node.path)
        })
}

/// When no trusted native command adapter is available, keep a verified
/// built-in cache directory manually recyclable instead of dropping to guidance.
pub(super) fn manual_fallback(ctx: &Context<'_>, row: &mut Item) -> bool {
    let Some(cache_id) = row
        .id
        .strip_prefix("cache:")
        .and_then(|rest| rest.split(':').next())
    else {
        return false;
    };
    if cache_id == "bun" {
        return false;
    }
    let Some(node) = row
        .path
        .as_deref()
        .and_then(|path| ctx.node(Path::new(path)))
    else {
        return false;
    };
    if !is_default_root(ctx, cache_id, node) {
        return false;
    }
    let Some(path) = node.path.to_str() else {
        return false;
    };
    if !node.is_dir || node.incomplete || node.links == 0 || !ctx.can_act(node) {
        return false;
    }
    row.tier = Tier::Regenerable;
    row.action = Action::Trash {
        path: path.to_owned(),
    };
    row.target = None;
    row.covers.clear();
    row.preselected = false;
    row.estimate_is_lower_bound = true;
    row.reason = ctx
        .t(
            "未找到可核验的工具清理适配器；可手选将此默认缓存目录移入回收站",
            "No verified tool cleanup adapter was found. You may manually recycle this default cache directory.",
        )
        .into();
    if !row
        .warnings
        .iter()
        .any(|warning| warning.contains("回收站") || warning.contains("Recycle Bin"))
    {
        row.warnings.push(
            ctx.t(
                "先关闭使用该缓存的程序；清空回收站后才释放空间",
                "Close programs using this cache first; space is freed only after emptying the Trash",
            )
            .into(),
        );
    }
    true
}

fn uv(ctx: &Context<'_>, n: &Node, mut prune: Item, projects: &[Thing]) -> Vec<Item> {
    prune.id = "uv:prune".into();
    prune.label = "uv cache prune".into();
    prune.reason = ctx
        .t(
            "仅清理陈旧缓存和不再引用的条目",
            "Prune stale and unreferenced entries",
        )
        .into();
    if !matches!(prune.action, Action::Command { .. }) {
        return vec![prune];
    }
    let mut clean = prune.clone();
    clean.id = "uv:clean".into();
    clean.label = "uv cache clean".into();
    clean.action = command(&["uv", "cache", "clean"]);
    clean.reason = ctx
        .t("整个 uv 缓存将被清空", "Clear the entire uv cache")
        .into();
    clean.covers = vec![prune.id.clone()];
    let mut combo = clean.clone();
    let mut actions = vec![clean.action.clone()];
    combo.covers.push(clean.id.clone());
    for venv in projects
        .iter()
        .filter(|t| t.kind == "project")
        .flat_map(|t| &t.items)
        .filter(|i| {
            i.preselected
                && i.label == "venv"
                && i.restore.as_deref() == Some("uv sync")
                && matches!(i.action, Action::Delete { .. })
        })
    {
        combo.covers.push(venv.id.clone());
        actions.push(venv.action.clone());
        combo.bytes = combo.bytes.saturating_add(venv.bytes);
    }
    let mut items = vec![prune, clean];
    if actions.len() > 1 {
        combo.id = "uv:combo".into();
        combo.label = format!("uv cache clean + {} venv", actions.len() - 1);
        combo.reason = ctx
            .t(
                "组合包含休眠项目的环境，先检查所有路径",
                "Includes inactive project environments. Check every path.",
            )
            .into();
        combo.restore = Some(
            ctx.t("请在各项目中运行 uv sync", "Run uv sync in each project")
                .into(),
        );
        combo.action = Action::Compound { actions };
        combo.preselected = false;
        combo.path = n.path.to_str().map(str::to_owned);
        items.push(combo);
    }
    items
}

fn npm_package(ctx: &Context<'_>, n: &Node) -> Option<(String, Option<String>)> {
    let manifest = |path: PathBuf| -> Option<serde_json::Value> {
        let node = ctx.node(&path)?;
        if node.logical > 1 << 20 {
            return None;
        }
        serde_json::from_slice(&ctx.read(node, 1 << 20)?).ok()
    };
    let package = manifest(n.path.join("package.json"))?;
    let mut first = None;
    for name in package["dependencies"].as_object()?.keys() {
        if name.is_empty()
            || name.contains("..")
            || name.starts_with('/')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-/@".contains(&b))
        {
            continue;
        }
        let Some(value) = manifest(n.path.join("node_modules").join(name).join("package.json"))
        else {
            continue;
        };
        let result = (name.clone(), value["version"].as_str().map(str::to_owned));
        if value.get("bin").is_some() {
            return Some(result);
        }
        first.get_or_insert(result);
    }
    first
}

fn npx(ctx: &Context<'_>, base: &Path) -> Vec<Item> {
    let mut rows = BTreeMap::<_, Vec<_>>::new();
    for dir in ctx
        .below(base)
        .filter(|n| n.is_dir && n.path.parent() == Some(base) && ctx.old(n.modified, 7))
    {
        let Some((package, version)) = npm_package(ctx, dir) else {
            continue;
        };
        rows.entry(package).or_default().push((dir, version));
    }
    rows.into_iter()
        .map(|(label, installs)| {
            let bytes = installs
                .iter()
                .fold(0u64, |sum, (n, _)| sum.saturating_add(n.bytes));
            let versions = installs
                .iter()
                .filter_map(|(_, v)| v.as_deref())
                .collect::<Vec<_>>()
                .join(", ");
            let mut row = Item {
                id: format!("npx:{label}"),
                label,
                bytes,
                reason: format!(
                    "{} {versions}",
                    ctx.t("npx 安装的版本", "Versions installed by npx")
                ),
                restore: Some(
                    ctx.t(
                        "下次使用 npx 时重新下载",
                        "Download again on the next npx invocation",
                    )
                    .into(),
                ),
                ..Item::default()
            };
            if installs.len() == 1 {
                row.path = installs[0].0.path.to_str().map(str::to_owned);
            }
            if installs.iter().all(|(n, _)| ctx.can_act(n)) {
                row.tier = Tier::Regenerable;
                row.action = Action::DeleteAll {
                    paths: installs.iter().map(|(n, _)| key(&n.path)).collect(),
                };
                row.estimate_is_lower_bound = true;
                row.warnings.push(
                    ctx.t(
                        "请先退出使用这些包的 MCP 服务或程序",
                        "Quit any MCP servers or programs using these packages first",
                    )
                    .into(),
                );
            }
            row
        })
        .collect()
}

pub(super) fn recognize(ctx: &Context<'_>, projects: &[Thing]) -> Vec<Thing> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for cache in CACHES {
        let minimum = match cache.id {
            "uv" => 200 * MB,
            "pnpm" => 100 * MB,
            _ => 50 * MB,
        };
        let mut paths = cache
            .roots
            .iter()
            .map(|path| ctx.index.root.join(path))
            .collect::<Vec<_>>();
        // Environment overrides identify additional in-scope metadata only.
        let custom = match cache.id {
            "bun" => Some(("BUN_INSTALL", "install/cache")),
            "npm" => Some(("npm_config_cache", "_cacache")),
            "npx" => Some(("npm_config_cache", "_npx")),
            "pip" => Some(("PIP_CACHE_DIR", "")),
            "uv" => Some(("UV_CACHE_DIR", "")),
            "cargo-registry" => Some(("CARGO_HOME", "registry")),
            _ => None,
        };
        if let Some((key, relative)) = custom
            && let Some(custom) = std::env::var_os(key)
        {
            let extra = PathBuf::from(custom).join(relative);
            if extra.is_absolute() && extra.starts_with(&ctx.index.root) && !paths.contains(&extra)
            {
                paths.push(extra);
            }
        }
        for path in paths {
            let Some(n) = ctx.node(&path) else { continue };
            if !n.is_dir
                || n.bytes < minimum
                || !ctx.visible(&path)
                || !seen.insert(n.path.as_path())
            {
                continue;
            }
            let row = cache_item(ctx, cache, n);
            let mut items = match cache.id {
                "uv" => uv(ctx, n, row, projects),
                "npx" => npx(ctx, &path),
                _ => vec![row],
            };
            if items.is_empty() {
                continue;
            }
            let mut id = format!("cache:{}", cache.id);
            if out.iter().any(|t: &Thing| t.id == id) {
                let suffix = format!(":{}", key(&path));
                id.push_str(&suffix);
                for row in &mut items {
                    row.id.push_str(&suffix);
                    for covered in &mut row.covers {
                        if covered.starts_with("uv:") {
                            covered.push_str(&suffix);
                        }
                    }
                }
            }
            out.push(thing(
                "devCache",
                id,
                format!("{} {}", cache.label, ctx.t("缓存", "cache")),
                Some(&n.path),
                n.bytes,
                items,
            ));
        }
    }
    order(&mut out);
    out
}
