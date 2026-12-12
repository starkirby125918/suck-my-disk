use super::*;

fn group(path: &Path) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match ext(path).as_str() {
        "c9r" | "c9s" | "part" | "crdownload" | "partial" | "appimage" => return None,
        "iso" | "img" | "dmg" | "pkg" | "mpkg" | "xip" | "ipsw" | "sparseimage" | "cdr"
        | "toast" | "msi" | "msix" | "msixbundle" | "deb" | "rpm" | "appx" | "flatpak" => (
            "installer",
            "安装包和磁盘映像",
            "Installers and disk images",
        ),
        "exe"
            if ["setup", "installer", "install-"]
                .iter()
                .any(|needle| name(path).to_ascii_lowercase().contains(needle)) =>
        {
            (
                "installer",
                "安装包和磁盘映像",
                "Installers and disk images",
            )
        }
        "vmdk" | "vdi" | "qcow2" | "vhd" | "vhdx" | "ova" | "hdd" => {
            ("vm", "虚拟机", "Virtual machines")
        }
        "mp4" | "mov" | "m4v" | "mkv" | "avi" | "webm" | "flv" | "wmv" | "mts" | "m2ts" | "mpg"
        | "mpeg" | "3gp" | "mxf" => ("video", "视频", "Videos"),
        "wav" | "aif" | "aiff" | "flac" | "mp3" | "m4a" | "aac" | "ogg" | "caf" | "ape" => {
            ("audio", "音频", "Audio")
        }
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "tbz" | "tbz2" | "xz" | "txz" | "zst" | "7z"
        | "rar" | "lz4" | "lzma" => ("archive", "压缩包", "Archives"),
        "gguf" | "safetensors" | "ckpt" | "pt" | "pth" | "onnx" | "mlmodel" | "npz" | "h5" => {
            ("model", "模型权重", "Model weights")
        }
        _ => ("other", "其他大文件", "Other large files"),
    })
}

fn model_folder<'a>(ctx: &Context<'a>, file: &'a Node) -> Option<&'a Node> {
    let mut result = None;
    for (depth, dir) in file.path.ancestors().skip(1).take(4).enumerate() {
        if dir == ctx.index.root || ctx.project_marker(dir) {
            break;
        }
        if ctx.has(dir, "model_index.json") {
            return ctx.node(dir);
        }
        if depth == 0 && ctx.has(dir, "config.json") {
            result = ctx.node(dir);
        }
    }
    result
}

fn installed<'a>(path: &Path, apps: &[&'a str]) -> Option<&'a str> {
    let mut key = String::new();
    let stem = path.file_stem()?.to_str()?;
    for word in stem.split([' ', '-', '_', '.', '(', ')', '[', ']', '+']) {
        if word
            .trim_start_matches('v')
            .starts_with(|c: char| c.is_ascii_digit())
        {
            break;
        }
        key.extend(word.to_lowercase().chars().filter(|c| c.is_alphanumeric()));
        if key.len() < 3 {
            continue;
        }
        if let Some(title) = apps.iter().find(|title| {
            title
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric())
                .eq(key.chars())
        }) {
            return Some(title);
        }
    }
    None
}

pub(super) fn recognize(ctx: &Context<'_>, earlier: &[Thing]) -> Vec<Thing> {
    let apps = earlier
        .iter()
        .filter(|t| t.kind == "app")
        .map(|t| t.title.as_str())
        .collect::<Vec<_>>();
    let covered = earlier
        .iter()
        .flat_map(|t| t.items.iter())
        .filter_map(|i| i.path.as_deref().map(Path::new))
        .collect::<HashSet<_>>();
    let mut hits = Vec::new();
    let mut grouped = BTreeMap::<&Path, (&Node, u64)>::new();
    for n in ctx
        .index
        .entries
        .iter()
        .filter(|n| !n.is_dir && n.bytes >= 20 * MB)
    {
        let p = &n.path;
        let Ok(rel) = p.strip_prefix(&ctx.index.root) else {
            continue;
        };
        if rel.iter().any(|c| {
            c.to_str().is_some_and(|s| {
                s.starts_with('.')
                    || s.to_ascii_lowercase().ends_with(".appimage.home")
                    || s.to_ascii_lowercase().ends_with(".appimage.config")
                    || matches!(
                        s,
                        "Library"
                            | "AppData"
                            | "Program Files"
                            | "Program Files (x86)"
                            | "node_modules"
                            | "__pycache__"
                            | "venv"
                            | "WindowsApps"
                    )
            })
        }) || p.ancestors().any(|a| covered.contains(a))
            || !ctx.visible(p)
            || (p.to_str().is_some() && crate::guard::denied(p))
        {
            continue;
        }
        let Some(g) = group(p) else {
            continue;
        };
        if n.bytes < 100 * MB && g.0 != "installer" {
            continue;
        }
        if crate::guard::git_tracked(p) {
            continue;
        }
        if g.0 == "model"
            && let Some(folder) = model_folder(ctx, n)
        {
            let (_, bytes) = grouped.entry(&folder.path).or_insert((folder, 0));
            *bytes = bytes.saturating_add(n.bytes);
        }
        hits.push((g, n));
    }
    grouped.retain(|_, (n, total)| total.saturating_mul(2) >= n.bytes);
    hits.retain(|(_, n)| !n.path.ancestors().any(|p| grouped.contains_key(p)));
    for (dir, (n, _)) in &grouped {
        if !dir.ancestors().skip(1).any(|p| grouped.contains_key(p))
            && !crate::guard::git_tracked(dir)
        {
            hits.push((("model", "模型权重", "Model weights"), n));
        }
    }
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (group, n) in hits {
        groups.entry(group).or_default().push(n);
    }
    let mut out = Vec::new();
    for ((kind, zh, en), mut files) in groups {
        files.sort_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
        let mut items = Vec::new();
        for n in files.iter().take(50) {
            let reason = match kind {
                "vm" => ctx
                    .t(
                        "此文件可能包含完整虚拟机，请先核对内容",
                        "This may be a complete virtual machine. Check its contents first.",
                    )
                    .into(),
                "model" => ctx
                    .t(
                        "模型分片可能互相依赖，请通过模型管理器检查",
                        "Model shards can depend on one another. Check the model manager.",
                    )
                    .into(),
                "installer" if let Some(title) = installed(&n.path, &apps) => {
                    format!("{} {title}", ctx.t("可能已安装", "Possibly installed"))
                }
                _ => ctx
                    .t(
                        "仅手动选择确认不再需要的个人文件",
                        "Manually select only files you no longer need",
                    )
                    .into(),
            };
            let mut row = item(
                format!("large:{}", key(&n.path)),
                display(&n.path),
                n,
                reason,
            );
            if kind != "model" {
                ctx.trash(&mut row, n);
            } else if catalog::standalone(ctx, n) {
                row.reason = ctx
                    .t(
                        "仅回收手选的独立 GGUF 文件，保留其目录",
                        "Move this standalone GGUF file to the Trash. Keep its directory.",
                    )
                    .into();
                ctx.trash(&mut row, n);
            }
            items.push(row);
        }
        let bytes = items
            .iter()
            .fold(0u64, |total, i| total.saturating_add(i.bytes));
        let mut t = thing(
            "largeFile",
            format!("large:{kind}"),
            ctx.t(zh, en),
            None,
            bytes,
            items,
        );
        t.detail = Some(format!(
            "{} {} / {}",
            ctx.t("显示", "Showing"),
            t.items.len(),
            files.len()
        ));
        out.push(t);
    }
    order(&mut out);
    out
}
