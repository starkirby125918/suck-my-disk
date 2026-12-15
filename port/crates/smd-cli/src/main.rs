mod args;
mod clean;

use args::Args;
use smd_core::Summary;
use smd_engine::Options;
use std::env;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

static CANCEL: AtomicBool = AtomicBool::new(false);

#[derive(Debug)]
struct Failure {
    code: u8,
    message: String,
}

impl Failure {
    fn usage(message: impl Into<String>) -> Self {
        Self {
            code: 2,
            message: message.into(),
        }
    }
    fn stale(message: impl Into<String>) -> Self {
        Self {
            code: 4,
            message: message.into(),
        }
    }
}
impl From<String> for Failure {
    fn from(message: String) -> Self {
        Self { code: 1, message }
    }
}
impl From<io::Error> for Failure {
    fn from(error: io::Error) -> Self {
        Self {
            code: if error.kind() == io::ErrorKind::Unsupported {
                4
            } else {
                1
            },
            message: error.to_string(),
        }
    }
}
type Result<T> = std::result::Result<T, Failure>;

fn t(zh: bool, chinese: &'static str, english: &'static str) -> &'static str {
    if zh { chinese } else { english }
}

fn escaped(input: &str) -> String {
    input
        .chars()
        .map(|c| if c.is_control() { '�' } else { c })
        .collect()
}

fn emit(out: &mut impl Write, value: &impl serde::Serialize) -> io::Result<()> {
    serde_json::to_writer(&mut *out, value)?;
    writeln!(out)
}

fn partial(errors: u64, zh: bool) -> u8 {
    if errors == 0 {
        return 0;
    }
    eprintln!(
        "smd: {}",
        t(
            zh,
            "部分目录或文件无法读取或计量",
            "Some entries could not be read or measured"
        )
    );
    3
}

#[cfg(windows)]
fn system_chinese() -> bool {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetUserDefaultUILanguage() -> u16;
    }
    // SAFETY: The function has no arguments or preconditions. The low ten
    // bits of LANGID identify the primary language (LANG_CHINESE = 4).
    let language = unsafe { GetUserDefaultUILanguage() };
    language & 0x03ff == 4
}

fn chinese() -> bool {
    match env::var("SMD_LANG").as_deref() {
        Ok("zh") => return true,
        Ok("en") => return false,
        _ => {}
    }
    for key in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(locale) = env::var(key)
            && !locale.is_empty()
        {
            return locale
                .split(['-', '_', '.', '@'])
                .next()
                .is_some_and(|lang| lang.eq_ignore_ascii_case("zh"));
        }
    }
    #[cfg(windows)]
    {
        system_chinese()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn print_summary(out: &mut impl Write, s: &Summary, json: bool, zh: bool) -> io::Result<()> {
    if json {
        serde_json::to_writer(&mut *out, s)?;
        return writeln!(out);
    }
    for (en, cn, value) in [
        ("Files", "文件数", s.files),
        ("Directories", "目录数", s.directories),
        ("Unique files", "去重文件数", s.unique_files),
        ("Logical bytes", "逻辑字节数", s.logical_bytes),
        ("Known allocated bytes", "已知分配字节数", s.allocated_bytes),
        ("Skipped", "跳过数", s.skipped),
        ("Errors", "错误数", s.errors),
    ] {
        writeln!(out, "{}  {value}", if zh { cn } else { en })?;
    }
    Ok(())
}

fn absolute(path: &Path) -> Result<PathBuf> {
    Ok(std::path::absolute(path)?)
}

fn scope(args: &Args, zh: bool) -> Result<(PathBuf, Options)> {
    let mut options = Options {
        zh,
        days: args.days.unwrap_or(30),
        threads: args.threads.unwrap_or(0),
        external: false,
    };
    if let Some(root) = &args.root {
        return Ok((absolute(root)?, options));
    }
    if let Some(path) = args.paths.first() {
        match args.cmd.as_str() {
            "things" | "reclaim" => {
                let root = absolute(path)?;
                if !smd_platform::volumes().contains(&root) {
                    return Err(Failure::usage(t(
                        zh,
                        "位置参数须为已挂载的本地卷，目录请用 --root",
                        "Expected a mounted local volume. Use --root for a directory.",
                    )));
                }
                options.external = true;
                return Ok((root, options));
            }
            "top" | "bench" => return Ok((absolute(path)?, options)),
            _ => {}
        }
    }
    let mut home = env::home_dir()
        .filter(|path| path.is_absolute())
        .ok_or_else(|| Failure::usage(t(zh, "请指定 --root", "Specify --root")))?;
    if args.cmd == "bench" {
        home.push("workspace")
    }
    Ok((home, options))
}

fn scan(args: &Args, zh: bool, out: &mut impl Write) -> Result<u8> {
    let mut roots = args
        .root
        .iter()
        .chain(&args.paths)
        .map(|path| absolute(path))
        .collect::<Result<Vec<_>>>()?;
    let multiple = roots.len() > 1;
    if multiple {
        // Validate the set before publishing any cache. A path under an
        // already selected root is redundant only on the same volume.
        roots.sort();
        let mut kept: Vec<(PathBuf, String, u128)> = Vec::new();
        for path in roots {
            let (volume, id) =
                smd_platform::fingerprint(&path).map_err(|e| Failure::usage(e.to_string()))?;
            if !path.is_dir() {
                return Err(Failure::usage(t(zh, "需要目录", "Expected directories")));
            }
            if !kept
                .iter()
                .any(|(p, v, i)| v == &volume && (*i == id || path.starts_with(p)))
            {
                kept.push((path, volume, id));
            }
        }
        roots = kept.into_iter().map(|(path, _, _)| path).collect();
    }
    let mut results = Vec::new();
    let mut errors = 0;
    for path in roots {
        let index = smd_platform::index(&path, args.threads.unwrap_or(0), &CANCEL)?;
        smd_engine::save_scan_with_cancel(&index, &CANCEL)?;
        errors += index.summary.errors;
        if !args.json {
            if multiple {
                writeln!(out, "{}", escaped(&path.to_string_lossy()))?
            }
            print_summary(out, &index.summary, false, zh)?;
        } else if multiple {
            results.push(serde_json::json!({"root":path.to_string_lossy(),"volumeId":index.volume_id,"summary":index.summary}));
        } else {
            print_summary(out, &index.summary, true, zh)?
        }
    }
    if args.json && multiple {
        emit(out, &results)?
    }
    Ok(partial(errors, zh))
}

fn top(args: &Args, root: &Path, options: &Options, out: &mut impl Write) -> Result<u8> {
    let zh = options.zh;
    let path = match (args.root.as_ref(), args.paths.first()) {
        (Some(_), Some(path)) => clean::target(path, root),
        _ => root.to_path_buf(),
    };
    if !path.starts_with(root) || path.components().any(|c| c == Component::ParentDir) {
        return Err(Failure::usage(t(
            zh,
            "目标超出扫描范围",
            "Target is outside the scan root",
        )));
    }
    let cached = if args.rescan {
        None
    } else {
        smd_engine::load_scan(root)?
    };
    let reused = cached.is_some();
    let tree = match cached {
        Some(tree) => tree,
        None => {
            let tree = smd_platform::index(root, options.threads, &CANCEL)?;
            smd_engine::save_scan_with_cancel(&tree, &CANCEL)?;
            tree
        }
    };
    if path != root
        && !tree
            .entries
            .iter()
            .any(|entry| entry.path == path && entry.is_dir)
    {
        return Err(Failure::stale(t(
            zh,
            "索引中没有此目录，请重新扫描",
            "Directory is missing from this index. Rescan.",
        )));
    }
    let mut entries = tree
        .entries
        .iter()
        .filter(|n| n.path.parent() == Some(&path))
        .collect::<Vec<_>>();
    entries.sort_unstable_by(|a, b| b.bytes.cmp(&a.bytes).then(a.path.cmp(&b.path)));
    entries.truncate(args.count.unwrap_or(25));
    if args.json {
        let rows = entries
            .into_iter()
            .map(|n| {
                serde_json::json!({
                    "path":n.path.to_string_lossy(),
                    "isDir":n.is_dir,
                    "bytes":n.bytes,
                    "logical":n.logical,
                    "modified":n.modified,
                    "links":n.links,
                    "incomplete":n.incomplete,
                    "cached":reused,
                })
            })
            .collect::<Vec<_>>();
        emit(out, &rows)?;
    } else {
        writeln!(
            out,
            "{}  {}",
            if reused {
                t(
                    zh,
                    "一小时内的缓存，使用 --rescan 刷新",
                    "Cached within one hour. Refresh with --rescan",
                )
            } else {
                t(zh, "扫描索引", "Scan index")
            },
            escaped(&path.to_string_lossy())
        )?;
        for n in entries {
            writeln!(
                out,
                "{:>14} B  {}{}",
                n.bytes,
                escaped(&n.path.to_string_lossy()),
                if n.incomplete { " *" } else { "" }
            )?;
        }
    }
    Ok(partial(tree.summary.errors, zh))
}

fn bench(args: &Args, root: &Path, zh: bool, out: &mut impl Write) -> Result<u8> {
    let mut rows = vec![];
    let mut errors = 0;
    let counts = args
        .threads
        .as_ref()
        .map_or([1, 4, 8, 16].as_slice(), std::slice::from_ref);
    for &threads in counts {
        let start = std::time::Instant::now();
        let tree = smd_platform::index(root, threads, &CANCEL)?;
        let elapsed = start.elapsed().as_secs_f64();
        errors += tree.summary.errors;
        if args.json {
            rows.push(
                serde_json::json!({"threads":threads,"seconds":elapsed,"summary":tree.summary}),
            );
        } else {
            writeln!(
                out,
                "{} {threads:2}  {elapsed:.4}s   {} {}",
                t(zh, "线程", "Threads"),
                tree.summary.files,
                t(zh, "个文件", "files")
            )?;
        }
    }
    if args.json {
        emit(out, &rows)?
    }
    Ok(partial(errors, zh))
}

fn records(args: &Args, root: &Path, zh: bool, out: &mut impl Write) -> Result<u8> {
    if args.cmd == "history" {
        let history = smd_engine::history(root)?;
        if args.json {
            emit(out, &history)?
        } else {
            for day in history {
                writeln!(
                    out,
                    "{}   {} {} B   {} {} B   {} {} B",
                    day.day,
                    t(zh, "已用", "Used"),
                    day.used,
                    t(zh, "可用", "Free"),
                    day.free,
                    t(zh, "已扫描", "Scanned"),
                    day.scanned
                )?;
            }
        }
    } else {
        let mut records = smd_engine::journal(root)?;
        if args.cmd == "wake" {
            let project = clean::target(&args.paths[0], root);
            if !project.starts_with(root) || project.components().any(|c| c == Component::ParentDir)
            {
                return Err(Failure::usage(t(
                    zh,
                    "项目超出扫描范围",
                    "Project is outside the scan root",
                )));
            }
            records.retain(|row| {
                row.status == "done"
                    && row.restore.is_some()
                    && row
                        .path
                        .as_deref()
                        .is_some_and(|p| Path::new(p).starts_with(&project))
            });
        }
        if args.json {
            emit(out, &records)?
        } else if records.is_empty() {
            writeln!(out, "{}", t(zh, "无匹配记录", "No matching records"))?
        } else {
            for row in records {
                writeln!(
                    out,
                    "{}  {}  {}  {}",
                    escaped(&row.ts),
                    escaped(&row.status),
                    escaped(&row.label),
                    escaped(&row.message)
                )?;
                for receipt in &row.recoveries {
                    let kind = if receipt.restored {
                        t(zh, "已还原", "Restored")
                    } else {
                        t(zh, "还原编号", "Recovery ID")
                    };
                    writeln!(out, "  {kind}  {}  {}", receipt.id, escaped(&receipt.path))?;
                }
                if let Some(restore) = row.restore {
                    writeln!(
                        out,
                        "  {}  {}",
                        escaped(row.path.as_deref().unwrap_or_default()),
                        escaped(&restore)
                    )?
                }
            }
        }
    }
    Ok(0)
}

fn restore(args: &Args, root: &Path, zh: bool, out: &mut impl Write) -> Result<u8> {
    let id = args
        .paths
        .first()
        .and_then(|p| p.to_str())
        .ok_or_else(|| Failure::usage("restore <id>"))?;
    if let Some(ticket) = &args.plan {
        let outcome =
            smd_engine::restore_with_cancel(root, id, ticket, &CANCEL).map_err(Failure::stale)?;
        if args.json {
            emit(out, &outcome)?
        } else {
            writeln!(
                out,
                "{}  {}",
                escaped(&outcome.message),
                escaped(outcome.path.as_deref().unwrap_or_default())
            )?
        }
        // A late signal must not report a committed restore as cancelled.
        CANCEL.store(false, Ordering::Release);
        if outcome.status == "review" {
            return Ok(3);
        }
    } else {
        let plan =
            smd_engine::preview_restore_with_cancel(root, id, &CANCEL).map_err(Failure::stale)?;
        if args.json {
            emit(out, &plan)?
        } else {
            writeln!(
                out,
                "{}  {}",
                t(zh, "仅预演，原位置", "Restore preview, original location"),
                escaped(&plan.recovery.path)
            )?;
            writeln!(
                out,
                "{}  {}  --yes --plan {}",
                t(zh, "同名不覆盖，过期时间", "No overwrite. Expires"),
                plan.expires_at,
                plan.plan_id
            )?;
        }
    }
    Ok(0)
}

fn update(args: &Args, zh: bool, out: &mut impl Write) -> Result<()> {
    if args.bundle.is_none() {
        return online_update(args, zh, out);
    }
    let bundle = args
        .bundle
        .as_deref()
        .ok_or_else(|| Failure::usage("--check"))?;
    let trusted = option_env!("SMD_UPDATE_PUBLIC_KEY");
    if let Some(destination) = &args.stage {
        let staged = smd_engine::update::stage(bundle, trusted, false, destination)
            .map_err(Failure::stale)?;
        if args.json {
            emit(out, &staged)?
        } else {
            writeln!(
                out,
                "{} {}  {}",
                t(
                    zh,
                    "已验签并解包，未运行",
                    "Verified and staged without running"
                ),
                escaped(&staged.update.version),
                escaped(&staged.directory.to_string_lossy())
            )?;
        }
    } else {
        let checked = smd_engine::update::check(bundle, trusted, false).map_err(Failure::stale)?;
        if args.json {
            emit(out, &checked)?
        } else {
            writeln!(
                out,
                "{} {}  {}  {} B  SHA-256 {}",
                t(zh, "已验签", "Verified"),
                escaped(&checked.version),
                escaped(&checked.archive),
                checked.bytes,
                checked.sha256
            )?;
        }
    }
    Ok(())
}

fn online_update(args: &Args, zh: bool, out: &mut impl Write) -> Result<()> {
    use smd_engine::update::{self, Channel};
    let channel = args.channel.unwrap_or_else(Channel::current);
    let offer = if let Some(dir) = &args.mirror {
        Some(update::from_directory(dir, channel, false).map_err(Failure::stale)?)
    } else {
        update::discover(channel, false, false, &CANCEL).map_err(Failure::stale)?
    };
    let Some(offer) = offer else {
        if args.json {
            emit(
                out,
                &serde_json::json!({"available":false,"channel":channel,"version":env!("CARGO_PKG_VERSION")}),
            )?;
        } else {
            writeln!(out, "{}", t(zh, "未发现更高版本", "No newer release found"))?;
        }
        return Ok(());
    };
    if let Some(dest) = &args.stage {
        let path = update::stage_portable(&offer, dest, &CANCEL).map_err(Failure::stale)?;
        if args.json {
            emit(
                out,
                &serde_json::json!({"version":offer.version,"directory":path,"installed":false}),
            )?;
        } else {
            writeln!(
                out,
                "{} {}  {}",
                t(
                    zh,
                    "已验签并解包，未安装",
                    "Verified and staged without installing"
                ),
                offer.version,
                escaped(&path.to_string_lossy())
            )?;
        }
    } else if args.install {
        let ready = update::download(&offer, &CANCEL).map_err(Failure::stale)?;
        let result = update::install(&ready, &CANCEL).map_err(Failure::stale)?;
        if args.json {
            emit(out, &result)?;
        } else {
            let state = if result.pending {
                t(
                    zh,
                    "已交给安装器，请稍后核对版本",
                    "Installer requested. Verify the version after it finishes",
                )
            } else {
                t(zh, "已安装，下次启动生效", "Installed for the next launch")
            };
            writeln!(out, "{state}  {}", result.version)?;
            if let Some(backup) = result.backup {
                writeln!(
                    out,
                    "{}  {}",
                    t(zh, "状态备份", "State backup"),
                    escaped(&backup.to_string_lossy())
                )?;
            }
        }
    } else if args.json {
        emit(out, &serde_json::json!({"available":true,"release":offer}))?;
    } else {
        writeln!(
            out,
            "{} {}  {} B  {}",
            t(zh, "可更新至", "Update available"),
            offer.version,
            offer.bytes,
            offer.method
        )?;
        for line in offer.notes.lines() {
            writeln!(out, "  {}", escaped(line))?;
        }
        let hint = match offer.method.as_str() {
            "apt" => t(
                zh,
                "请通过已配置的受信 APT 软件源升级 smd-cli",
                "Use your configured trusted APT repository to upgrade smd-cli",
            ),
            "windows-portable" => t(
                zh,
                "请追加 --stage <新目录> 解包",
                "Append --stage <new-directory> to extract the portable update",
            ),
            _ => t(
                zh,
                "确认安装请追加 --install --yes",
                "Append --install --yes to install",
            ),
        };
        writeln!(out, "{hint}")?;
    }
    Ok(())
}

fn run(zh: bool) -> Result<u8> {
    let _ = smd_engine::update::housekeeping();
    let help = t(zh, args::HELP_ZH, args::HELP);
    let args = Args::parse(env::args_os().skip(1)).ok_or_else(|| {
        Failure::usage(format!(
            "{}\n{help}",
            t(zh, "参数错误", "Invalid arguments")
        ))
    })?;
    let mut out = io::stdout().lock();
    match args.cmd.as_str() {
        "--version" | "-V" => writeln!(out, "smd {}", env!("CARGO_PKG_VERSION"))?,
        "--help" | "-h" | "help" => writeln!(out, "{help}")?,
        "volumes" => {
            let volumes = smd_platform::volumes();
            if args.json {
                emit(
                    &mut out,
                    &volumes
                        .iter()
                        .map(|p| p.to_string_lossy())
                        .collect::<Vec<_>>(),
                )?
            } else {
                for v in volumes {
                    writeln!(out, "{}", escaped(&v.to_string_lossy()))?
                }
            }
        }
        _ => {
            ctrlc::set_handler(|| {
                if CANCEL.swap(true, Ordering::SeqCst) {
                    std::process::exit(130)
                }
            })
            .map_err(|e| e.to_string())?;
            if args.cmd == "update" {
                update(&args, zh, &mut out)?;
                return Ok(0);
            }
            if args.cmd == "scan" {
                return scan(&args, zh, &mut out);
            }
            let (root, options) = scope(&args, zh)?;
            return match args.cmd.as_str() {
                "bench" => bench(&args, &root, zh, &mut out),
                "top" => top(&args, &root, &options, &mut out),
                "history" | "journal" | "wake" => records(&args, &root, zh, &mut out),
                "restore" => restore(&args, &root, zh, &mut out),
                _ => clean::run(&args, &root, &options, &CANCEL, &mut out),
            };
        }
    }
    Ok(0)
}

fn main() -> ExitCode {
    let zh = chinese();
    let result = run(zh);
    if CANCEL.load(Ordering::SeqCst) {
        return ExitCode::from(130);
    }
    match result {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            eprintln!("smd: {}", err.message);
            ExitCode::from(err.code)
        }
    }
}
