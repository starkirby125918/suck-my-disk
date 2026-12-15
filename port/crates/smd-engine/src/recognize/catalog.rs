use super::*;

#[cfg(windows)]
mod msix;
mod ownership;
#[cfg(any(windows, test))]
mod registry;
mod weights;
pub(super) use weights::standalone;

fn ollama(ctx: &Context<'_>, base: &Path) -> Vec<Item> {
    let mut items = Vec::new();
    let mut seen = HashSet::<String>::new();
    let manifests = base.join("manifests");
    for node in ctx
        .below(&manifests)
        .filter(|n| !n.is_dir && n.logical <= 1 << 20)
    {
        let Some(data) = ctx.read(node, 1 << 20) else {
            continue;
        };
        let Ok(json) = serde_json::from_slice::<serde_json::Value>(&data) else {
            continue;
        };
        let Some(layers) = json["layers"].as_array() else {
            continue;
        };
        let mut bytes = 0u64;
        for layer in layers {
            let Some(digest) = layer["digest"]
                .as_str()
                .and_then(|s| s.strip_prefix("sha256:"))
            else {
                continue;
            };
            if digest.len() != 64
                || !digest.bytes().all(|b| b.is_ascii_hexdigit())
                || !seen.insert(digest.into())
            {
                continue;
            }
            if let Some(blob) = ctx.node(&base.join("blobs").join(format!("sha256-{digest}")))
                && !blob.is_dir
            {
                bytes = bytes.saturating_add(blob.bytes);
            }
        }
        let Some(parent) = node.path.parent() else {
            continue;
        };
        let mut label = format!("{}:{}", name(parent), name(&node.path));
        if let Some(org) = parent.parent()
            && org != manifests
            && name(org) != "library"
        {
            label = format!("{}/{label}", name(org));
        }
        let mut row = item(
            format!("ollama:{}", key(&node.path)),
            label.clone(),
            node,
            "",
        );
        let pull = format!("ollama pull {label}");
        let zh_reason =
            format!("共享层只计一次。可在终端运行 ollama rm {label} 移除；之后用 {pull} 重新下载");
        let en_reason = format!(
            "Shared layers count once. Run ollama rm {label} in a terminal to remove it; download it again with {pull}"
        );
        row.reason = ctx.t(&zh_reason, &en_reason).into();
        row.restore = Some(pull);
        row.bytes = bytes;
        items.push(row);
    }
    items
}

pub(super) fn models(ctx: &Context<'_>) -> Vec<Thing> {
    let mut out = Vec::new();
    let root = &ctx.index.root;
    for dir in ctx.index.entries.iter().filter(|n| n.is_dir) {
        let path = &dir.path;
        let (id, title) = if *path == root.join(".ollama/models") {
            ("ollama", "Ollama")
        } else if *path == root.join(".cache/huggingface/hub") {
            ("hf", "Hugging Face")
        } else if *path == root.join(".cache/modelscope/hub") {
            ("modelscope", "ModelScope")
        } else if *path == root.join(".lmstudio/models")
            || *path == root.join(".cache/lm-studio/models")
        {
            ("lms", "LM Studio")
        } else {
            continue;
        };
        if !ctx.visible(path) {
            continue;
        }
        let items = if id == "ollama" {
            ollama(ctx, path)
        } else {
            ctx.below(path)
                .filter(|n| n.is_dir && n.bytes >= 100 * MB && ctx.visible(&n.path))
                .filter_map(|n| {
                    let rel = n.path.strip_prefix(path).ok()?;
                    let label = match (id, rel.components().count()) {
                        ("hf", 1) => name(&n.path)
                            .strip_prefix("models--")
                            .or_else(|| name(&n.path).strip_prefix("datasets--"))?
                            .replace("--", "/"),
                        ("lms" | "modelscope", 2) => rel.to_string_lossy().replace('\\', "/"),
                        _ => return None,
                    };
                    let mut row = item(
                        format!("{id}:{}", key(&n.path)),
                        label,
                        n,
                        ctx.t(
                            "通过对应模型工具管理，避免破坏共享分片",
                            "Use the model manager to preserve shared shards",
                        ),
                    );
                    if dir.incomplete {
                        return Some(row);
                    }
                    if id == "lms" {
                        row.reason = ctx
                            .t(
                                "LM Studio 管理的模型目录；确认不再使用后可手选移入回收站",
                                "A model folder managed by LM Studio. Close programs using it, then review and manually move it to the Trash.",
                            )
                            .into();
                        ctx.trash(&mut row, n);
                        row.preselected = false;
                    } else if ctx.can_act(n) && !n.incomplete {
                        row.tier = Tier::Regenerable;
                        row.action = Action::Trash {
                            path: n.path.to_str().map(str::to_owned).unwrap_or_default(),
                        };
                        row.preselected = false;
                        row.estimate_is_lower_bound = true;
                        row.restore = Some(
                            ctx.t(
                                "用到时会重新下载模型",
                                "Download the model again when next used",
                            )
                            .into(),
                        );
                        row.reason = ctx
                            .t(
                                "已缓存的模型仓库目录；确认可重新下载后可手选移入回收站",
                                "A cached model repository. Confirm it can be downloaded again, then optionally move it to the Trash.",
                            )
                            .into();
                        row.warnings.push(
                            ctx.t(
                                "先关闭使用该模型的程序；清空回收站后才释放空间",
                                "Close programs using this model first. Space is freed only after emptying the Trash.",
                            )
                            .into(),
                        );
                        if id == "hf" {
                            row.reason.push_str(ctx.t(
                                "；官方缓存工具可先预演：hf cache rm <repo-id> --dry-run（本工具不代执行）",
                                "; preview with the official cache tool first: hf cache rm <repo-id> --dry-run (not run by this tool)",
                            ));
                        }
                        if !ctx.old(n.modified, 7) {
                            row.warnings.push(
                                ctx.t(
                                    "最近仍有改动，请先确认模型不再需要",
                                    "Changed recently. Confirm the model is no longer needed first.",
                                )
                                .into(),
                            );
                        }
                    }
                    Some(row)
                })
                .collect()
        };
        if !items.is_empty() || dir.bytes >= 100 * MB {
            out.push(thing(
                "model",
                format!("model:{id}:{}", key(path)),
                title,
                Some(path),
                dir.bytes,
                items,
            ));
        }
    }
    order(&mut out);
    out
}

pub(super) fn system(ctx: &Context<'_>) -> Vec<Thing> {
    let mut result = thing(
        "system",
        "system:coverage".into(),
        ctx.t("扫描范围", "Scan coverage"),
        Some(&ctx.index.root),
        ctx.index.summary.allocated_bytes,
        vec![],
    );
    let s = &ctx.index.summary;
    result.detail = Some(format!(
        "{} {} · {} {} · {} {}",
        ctx.t("已访问目录", "Directories"),
        s.directories,
        ctx.t("已跳过", "Skipped"),
        s.skipped,
        ctx.t("错误", "Errors"),
        s.errors
    ));
    let mut out = vec![result];
    if ctx.index.volume_total > 0 {
        let mut used = thing(
            "system",
            "system:volume".into(),
            ctx.t("卷已用空间", "Volume space in use"),
            None,
            ctx.index.volume_total.saturating_sub(ctx.index.volume_free),
            vec![],
        );
        used.detail = Some(
            ctx.t(
                "卷统计包含扫描范围以外的文件和文件系统开销",
                "Volume totals include files outside the scan and filesystem overhead",
            )
            .into(),
        );
        out.push(used);
    }
    out
}

fn data_directory(path: &Path) -> bool {
    path.parent().is_some_and(|p| {
        p.ends_with(".config")
            || p.ends_with("AppData/Roaming")
            || p.ends_with("AppData/Local")
            || p.ends_with(".var/app")
    })
}

pub(super) fn app_data(ctx: &Context<'_>) -> Vec<Thing> {
    let mut out = vec![];
    for n in ctx.index.entries.iter().filter(|n| {
        n.is_dir && n.bytes >= 1_000 * MB && data_directory(&n.path) && ctx.visible(&n.path)
    }) {
        if matches!(
            name(&n.path),
            "Programs" | "Microsoft" | "Google" | "Packages" | "Temp"
        ) {
            continue;
        }
        let advice = match name(&n.path) {
            "Docker" | "docker-desktop" => ctx.t(
                "请在 Docker 中查看构建缓存和镜像，保留虚拟磁盘",
                "Review images and build caches in Docker. Keep the virtual disk.",
            ),
            "WeChat" | "Tencent" | "Weixin" => ctx.t(
                "请在微信的存储空间设置中清理聊天附件",
                "Manage attachments from WeChat storage settings",
            ),
            _ => ctx.t(
                "通过应用的存储设置清理，保留配置与用户数据",
                "Use the app's storage settings to preserve preferences and user data",
            ),
        };
        let id = format!("appData:{}", key(&n.path));
        let row = item(id.clone(), display(&n.path), n, advice);
        out.push(thing(
            "appData",
            id,
            display(&n.path),
            Some(&n.path),
            n.bytes,
            vec![row],
        ));
    }
    order(&mut out);
    out
}

// Parse display metadata only. Desktop launchers can contain arbitrary commands.
fn desktop_title(ctx: &Context<'_>, n: &Node) -> Option<String> {
    let bytes = ctx.read(n, 64 << 10)?;
    let text = std::str::from_utf8(&bytes).ok()?;
    let fields: HashMap<_, _> = text
        .lines()
        .skip_while(|s| s.trim() != "[Desktop Entry]")
        .skip(1)
        .take_while(|s| !s.starts_with('['))
        .filter_map(|line| line.split_once('='))
        .collect();
    if fields.get("Type") != Some(&"Application") || fields.get("Hidden") == Some(&"true") {
        return None;
    }
    let title = if ctx.zh {
        fields.get("Name[zh_CN]").or_else(|| fields.get("Name[zh]"))
    } else {
        None
    }
    .or_else(|| fields.get("Name"))?;
    (!title.trim().is_empty() && !title.chars().any(char::is_control)).then(|| title.to_string())
}

pub(super) fn apps(ctx: &Context<'_>) -> Vec<Thing> {
    let mut out = Vec::new();
    let mut windows = BTreeMap::new();
    for n in &ctx.index.entries {
        if n.is_dir {
            continue;
        }
        let Some(suffix) = known_ext(&n.path, &["desktop", "appimage", "exe"]) else {
            continue;
        };
        let Some(parent) = n.path.parent() else {
            continue;
        };
        if !ctx.visible(&n.path) {
            continue;
        }
        let (title, portable) = match suffix {
            "desktop" if parent.ends_with("share/applications") => {
                let Some(title) = desktop_title(ctx, n) else {
                    continue;
                };
                (title, false)
            }
            "appimage" => (display(&n.path), true),
            "exe" => {
                let Some(app) = parent
                    .ancestors()
                    .take_while(|p| p.starts_with(&ctx.index.root))
                    .find(|p| {
                        p.parent().is_some_and(|a| {
                            a.ends_with("AppData/Local/Programs")
                                || a.ends_with("Program Files")
                                || a.ends_with("Program Files (x86)")
                        })
                    })
                else {
                    continue;
                };
                if let Some(dir) = ctx.node(app)
                    && !name(app).eq_ignore_ascii_case("suckmydisk")
                {
                    windows.insert(app, dir);
                }
                continue;
            }
            _ => continue,
        };
        if title.to_ascii_lowercase().starts_with("suckmydisk") {
            continue;
        }
        let id = format!("apps:{}", key(&n.path));
        let reason = if portable {
            ctx.t(
                "仅回收独立 AppImage，保留用户数据",
                "Move only the standalone AppImage to the Trash. Keep user data.",
            )
        } else {
            ctx.t(
                "此文件为启动器，请通过原安装渠道卸载应用",
                "This file is a launcher. Uninstall through the original package manager.",
            )
        };
        let mut row = item(
            format!("apps:uninstall:{}", key(&n.path)),
            title.clone(),
            n,
            reason,
        );
        row.app = row.path.clone();
        if portable {
            ctx.trash(&mut row, n);
        }
        out.push(thing("app", id, title, Some(&n.path), n.bytes, vec![row]));
    }
    for (path, n) in windows {
        let mut row=item(format!("apps:uninstall:{}",key(path)),display(path),n,ctx.t("在 Windows 设置的已安装应用中卸载，避免留下服务和共享组件","Uninstall from Installed apps in Windows Settings to handle services and shared components"));
        row.app = row.path.clone();
        out.push(thing(
            "app",
            format!("apps:{}", key(path)),
            display(path),
            Some(path),
            n.bytes,
            vec![row],
        ));
    }
    #[cfg(windows)]
    registry::decorate(ctx, &mut out, registry::entries(ctx));
    ownership::attach(ctx, &mut out);
    out.extend(flatpak_user_apps(ctx));
    #[cfg(windows)]
    if directories::BaseDirs::new().is_some_and(|dirs| dirs.home_dir() == ctx.index.root) {
        out.extend(msix::apps(ctx.zh));
    }
    order(&mut out);
    out
}

/// A user-level Flatpak install is a directory tree, not a command database.
/// Only deployments under the standard home-scoped app directory with a real
/// `deploy` file and a valid 64-hex commit are listed. The row is guidance only:
/// removing it requires the user to run the package manager, and shared
/// runtimes/profile data are never invented or auto-deleted.
fn flatpak_user_apps(ctx: &Context<'_>) -> Vec<Thing> {
    let mut out = Vec::new();
    if ctx.protected_root || ctx.external {
        return out;
    }
    let base = ctx.index.root.join(".local/share/flatpak/app");
    let Some(base_node) = ctx.node(&base) else {
        return out;
    };
    if !base_node.is_dir || !ctx.visible(&base) {
        return out;
    }
    let mut found = BTreeMap::<(String, String, String), (&Node, u64)>::new();
    for deploy in ctx.below(&base) {
        if deploy.is_dir
            || deploy.path.file_name().and_then(|s| s.to_str()) != Some("deploy")
            || deploy.incomplete
        {
            continue;
        }
        let Ok(relative) = deploy.path.strip_prefix(&base) else {
            continue;
        };
        let parts = relative
            .components()
            .map(|c| c.as_os_str().to_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>();
        let Some(parts) = parts else { continue };
        if parts.len() != 5 || parts[4] != "deploy" {
            continue;
        }
        let (app_id, arch, branch, commit) = (&parts[0], &parts[1], &parts[2], &parts[3]);
        if !valid_flatpak_id(app_id)
            || !valid_flatpak_token(arch)
            || !valid_flatpak_token(branch)
            || commit.len() != 64
            || !commit
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            continue;
        }
        if !ctx.visible(&deploy.path) {
            continue;
        }
        let Some(deployment) = ctx.node(deploy.path.parent().unwrap_or(&deploy.path)) else {
            continue;
        };
        let key = (app_id.clone(), arch.clone(), branch.clone());
        match found.get(&key) {
            Some((_, bytes)) if *bytes >= deployment.bytes => {}
            _ => {
                found.insert(key, (deployment, deployment.bytes));
            }
        }
    }
    for ((app_id, arch, branch), (deployment, bytes)) in found {
        let refname = format!("{app_id}/{arch}/{branch}");
        let Some(deploy_file) = ctx.node(&deployment.path.join("deploy")) else {
            continue;
        };
        let Some(deploy_str) = deploy_file.path.to_str().map(str::to_owned) else {
            continue;
        };
        let zh = format!(
            "用户级 Flatpak 应用（{refname}）。在终端运行 flatpak uninstall --user --noninteractive {app_id} 卸载；只卸载应用，不删除用户数据。"
        );
        let en = format!(
            "User-level Flatpak application ({refname}). Run flatpak uninstall --user --noninteractive {app_id} in a terminal to uninstall; user data is not deleted."
        );
        let mut row = item(
            format!("flatpak:uninstall:{app_id}:{arch}:{branch}"),
            app_id.clone(),
            deploy_file,
            ctx.t(&zh, &en),
        );
        row.bytes = bytes;
        row.app = Some(app_id.clone());
        row.restore = Some(format!("flatpak install --user <remote> {app_id}"));
        let mut candidate = row.clone();
        candidate.tier = Tier::Regenerable;
        candidate.action = Action::Command {
            argv: vec![
                "flatpak".into(),
                "uninstall".into(),
                "--user".into(),
                "--noninteractive".into(),
                refname.clone(),
            ],
            cwd: None,
        };
        candidate.target = Some(serde_json::json!({
            "flatpak": {"ref": refname, "deploy": deploy_str}
        }));
        if crate::tools::available(&candidate, &ctx.index.root) {
            row = candidate;
            row.preselected = false;
            row.estimate_is_lower_bound = true;
            let zh_action = format!(
                "可手选永久卸载用户级 Flatpak 应用（{refname}）；只移除该应用安装，保留用户数据与共享 runtime，卸载后无法通过 SMD 还原。"
            );
            let en_action = format!(
                "Optional permanent uninstall of the user-level Flatpak application ({refname}). Only this app installation is removed; user data and shared runtimes are kept, and SMD cannot restore it."
            );
            row.reason = ctx.t(&zh_action, &en_action).into();
            row.warnings.push(
                ctx.t(
                    "先关闭该应用；确认后执行 flatpak --user uninstall，无法从回收站恢复",
                    "Close the app first; flatpak --user uninstall runs after confirmation and cannot be restored from the Trash",
                )
                .into(),
            );
        }
        let app_root = deployment
            .path
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent);
        out.push(thing(
            "app",
            format!("flatpak:{app_id}:{arch}:{branch}"),
            app_id,
            app_root,
            bytes,
            vec![row],
        ));
    }
    out
}

fn valid_flatpak_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('.')
        && !s.ends_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn valid_flatpak_id(s: &str) -> bool {
    s.len() <= 255
        && s.split('.').count() >= 3
        && s.split('.').all(|part| {
            !part.is_empty()
                && part.as_bytes()[0].is_ascii_alphabetic()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
}
