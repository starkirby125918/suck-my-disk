//! Numbered selections refer to the previously displayed report only.
//! Execution always names a saved plan and never regenerates one on a miss.
use super::{Args, Failure, Result, emit, escaped, partial, t};
use smd_engine::{Action, Item, Options, Report, Snapshot, Thing, Tier};
use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

fn numbered(report: &Report) -> impl Iterator<Item = &Item> {
    report
        .things
        .iter()
        .flat_map(|thing| &thing.items)
        .filter(|i| i.tier != Tier::Guide)
}

fn preselected(row: &Item) -> bool {
    row.preselected && matches!(row.tier, Tier::Regenerable | Tier::Lossless)
}

fn selection(args: &Args, report: &Report, zh: bool) -> Result<Vec<String>> {
    let rows = numbered(report).collect::<Vec<_>>();
    let mut ids = HashSet::new();
    if rows.iter().any(|row| !ids.insert(&row.id)) {
        return Err(Failure::stale(t(
            zh,
            "重复的候选编号，请重新扫描",
            "Ambiguous candidate IDs. Rescan.",
        )));
    }
    let mut chosen = rows
        .iter()
        .map(|row| args.select.is_none() && preselected(row))
        .collect::<Vec<_>>();
    for (numbers, on) in [
        (args.select.as_deref().unwrap_or_default(), true),
        (args.add.as_slice(), true),
        (args.remove.as_slice(), false),
    ] {
        for &n in numbers {
            let Some(flag) = n.checked_sub(1).and_then(|i| chosen.get_mut(i)) else {
                return Err(Failure::usage(t(
                    zh,
                    "选择编号超出报告范围",
                    "Selection is outside the report",
                )));
            };
            *flag = on;
        }
    }
    Ok(rows
        .into_iter()
        .zip(chosen)
        .filter(|(_, on)| *on)
        .map(|(row, _)| row.id.clone())
        .collect())
}

pub fn target(path: &Path, root: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_owned()
    } else {
        root.join(path)
    }
}

// Hibernation selects several artifacts at once. Require an identified
// build output with a verified restore recipe.
fn hibernatable(index: &smd_core::Index, project: &Path, item: &Item) -> bool {
    let Action::Delete { path } = &item.action else {
        return false;
    };
    let Some(restore) = item.restore.as_deref().filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    // A recent build may be deliberately hibernated. Fail closed on all
    // other warnings, including warnings from a newer recognizer.
    if item.tier != Tier::Regenerable
        || item.path.as_ref() != Some(path)
        || item.id.strip_prefix("art:") != Some(path.as_str())
        || item.warnings.iter().any(|w| {
            !matches!(
                w.as_str(),
                "最近一周有改动或时间未知" | "Changed within seven days or time unknown"
            )
        })
    {
        return false;
    }
    let artifact = Path::new(path);
    let Some(parent) = artifact.parent().filter(|p| p.starts_with(project)) else {
        return false;
    };
    let lookup = |path: &Path| {
        index
            .entries
            .binary_search_by(|n| n.path.as_path().cmp(path))
            .ok()
    };
    let Some(pos) = lookup(artifact) else {
        return false;
    };
    let dir = &index.entries[pos];
    if !dir.is_dir
        || dir.incomplete
        || dir.id == 0
        || dir.modified <= 0
        || smd_engine::guard::denied(artifact)
        || smd_engine::guard::git_tracked(artifact)
    {
        return false;
    }
    let file = |path: &Path| {
        lookup(path).is_some_and(|i| {
            let n = &index.entries[i];
            !n.is_dir && !n.incomplete && n.links == 1 && n.id != 0
        })
    };
    let inherited = |marker: &str| {
        parent
            .ancestors()
            .take_while(|p| p.starts_with(project))
            .any(|p| file(&p.join(marker)))
    };
    let kind = artifact
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let evidence = match (kind, restore) {
        ("node_modules", recipe) if file(&parent.join("package.json")) => match recipe {
            "npm ci" => inherited("package-lock.json") || inherited("npm-shrinkwrap.json"),
            "pnpm install" => inherited("pnpm-lock.yaml"),
            "bun install" => inherited("bun.lock") || inherited("bun.lockb"),
            "yarn install" => inherited("yarn.lock"),
            _ => false,
        },
        (".venv" | "venv", "uv sync") => file(&artifact.join("pyvenv.cfg")) && inherited("uv.lock"),
        (".venv" | "venv", "poetry install") => {
            file(&artifact.join("pyvenv.cfg")) && inherited("poetry.lock")
        }
        ("target", "cargo build") => file(&parent.join("Cargo.toml")),
        (".build", "swift build") => file(&parent.join("Package.swift")),
        (".gradle", "gradlew.bat build" | "./gradlew build") => {
            file(&parent.join("build.gradle")) || file(&parent.join("build.gradle.kts"))
        }
        (".dart_tool", "flutter pub get") => file(&parent.join("pubspec.yaml")),
        (
            ".next" | ".nuxt" | ".turbo" | ".svelte-kit" | ".parcel-cache" | ".angular",
            "npm run build",
        ) => file(&parent.join("package.json")),
        _ => false,
    };
    if !evidence {
        return false;
    }
    index.entries[pos + 1..]
        .iter()
        .take_while(|n| n.path.starts_with(artifact))
        .all(|n| {
            if n.incomplete || n.id == 0 || (!n.is_dir && n.links != 1) {
                return false;
            }
            let Some(name) = n.path.file_name().and_then(|s| s.to_str()) else {
                return false;
            };
            let lower = name.to_ascii_lowercase();
            if matches!(lower.as_str(), ".git" | ".hg" | ".svn" | ".env")
                || name.chars().any(char::is_control)
            {
                return false;
            }
            let extension = lower.rsplit_once('.').map_or("", |(_, ext)| ext);
            let relative = n.path.strip_prefix(artifact).expect("checked descendant");
            if matches!(
                extension,
                "png" | "jpg" | "jpeg" | "mp4" | "mov" | "wav" | "mp3" | "blend" | "exr" | "dpx"
            ) {
                return false;
            }
            // Installed dependencies contain code by design. Do not extend that
            // exception to loose source files placed directly in a build folder.
            if !n.is_dir
                && matches!(
                    extension,
                    "rs" | "py"
                        | "js"
                        | "ts"
                        | "jsx"
                        | "tsx"
                        | "swift"
                        | "go"
                        | "c"
                        | "cpp"
                        | "java"
                        | "kt"
                        | "dart"
                        | "vue"
                        | "svelte"
                )
            {
                return match kind {
                    "node_modules" => n
                        .path
                        .ancestors()
                        .skip(1)
                        .take_while(|p| *p != artifact)
                        .any(|dir| file(&dir.join("package.json"))),
                    ".venv" | "venv" => relative.iter().any(|s| s == "site-packages"),
                    _ => false,
                };
            }
            true
        })
}

fn specific(args: &Args, snapshot: &Snapshot, zh: bool) -> Result<Vec<String>> {
    let name = &args.paths[0];
    let absolute = target(name, &snapshot.index.root);
    let project = args.cmd == "hibernate";
    let kind = if project { "project" } else { "app" };
    let mut candidates = snapshot.report.things.iter().filter(|thing| {
        thing.kind == kind
            && (thing
                .path
                .as_deref()
                .is_some_and(|p| Path::new(p) == absolute)
                || (!project
                    && name.components().count() == 1
                    && name
                        .to_str()
                        .is_some_and(|s| thing.title.eq_ignore_ascii_case(s))))
    });
    let missing = || {
        Failure::stale(t(
            zh,
            "未找到唯一、可安全操作的目标。请使用完整路径查看报告",
            "No unique supported target. Check the report and specify the full path.",
        ))
    };
    let thing = candidates.next().ok_or_else(missing)?;
    if candidates.next().is_some() {
        return Err(missing());
    }
    let ids = thing
        .items
        .iter()
        .filter(|i| {
            if project {
                hibernatable(&snapshot.index, &absolute, i)
            } else if args.keep_app {
                i.tier == Tier::Regenerable
                    && !matches!(i.action, Action::None | Action::Erase { .. })
            } else {
                i.tier == Tier::Yours
                    && i.app == thing.path
                    && matches!(i.action, Action::Trash { .. })
            }
        })
        .map(|i| i.id.clone())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Err(Failure::stale(
            thing
                .items
                .iter()
                .find(|i| i.tier == Tier::Guide)
                .map(|i| escaped(&i.reason))
                .unwrap_or_else(|| missing().message),
        ));
    }
    Ok(ids)
}

// A path or label can contain a line break, an escape sequence, or a text
// direction override. Show the character rather than letting it alter the UI.
fn printable(text: &str) -> String {
    let mut output = String::new();
    for c in text.chars() {
        match c {
            '\n' => output.push_str("\\n"),
            '\r' => output.push_str("\\r"),
            '\t' => output.push_str("\\t"),
            '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' => output.extend(c.escape_unicode()),
            _ if c.is_control() => output.extend(c.escape_unicode()),
            _ => output.push(c),
        }
    }
    output
}

fn show_action(out: &mut impl Write, action: &Action, zh: bool) -> Result<()> {
    let trash = t(zh, "移入回收站", "Move to Trash");
    match action {
        Action::Delete { path } | Action::Trash { path } => {
            writeln!(out, "    {trash}  {}", printable(path))?
        }
        Action::DeleteAll { paths } => {
            for path in paths {
                writeln!(out, "    {trash}  {}", printable(path))?
            }
        }
        Action::Compound { actions } => {
            for step in actions {
                show_action(out, step, zh)?
            }
        }
        Action::Command { argv, cwd } => {
            let args = argv
                .iter()
                .map(|arg| format!("{arg:?}"))
                .collect::<Vec<_>>()
                .join(" ");
            writeln!(
                out,
                "    {}  {}",
                t(zh, "运行工具（不可撤销）", "Run tool (permanent)"),
                printable(&args)
            )?;
            let cwd = cwd
                .as_deref()
                .unwrap_or_else(|| t(zh, "隔离的临时目录", "Isolated temporary directory"));
            writeln!(
                out,
                "    {}  {}",
                t(zh, "工作目录", "Working directory"),
                printable(cwd)
            )?;
        }
        Action::Erase { db, .. } => writeln!(
            out,
            "    {}  {}",
            t(zh, "永久清除数据库记录", "Erase records permanently"),
            printable(db)
        )?,
        Action::None => writeln!(out, "    {}", t(zh, "仅指引", "Guidance only"))?,
    }
    Ok(())
}

fn show_preview(out: &mut impl Write, preview: &smd_engine::Preview, zh: bool) -> Result<()> {
    writeln!(
        out,
        "{}  {}  {}  {} B",
        t(zh, "仅预演，未修改目标文件。选中", "Preview only. Selected"),
        preview.items.len(),
        t(zh, "项，预计立即释放", "items. Estimated immediate release"),
        preview.freed
    )?;
    if preview.recycled_bytes > 0 {
        writeln!(
            out,
            "{}  {} B",
            t(
                zh,
                "将移入回收站的占用（硬链接去重）",
                "Moving to Trash (hard links counted once)"
            ),
            preview.recycled_bytes
        )?;
        if preview.linked_bytes > 0 {
            writeln!(
                out,
                "{}  {} B",
                t(zh, "其中其他位置仍有硬链接", "Still linked elsewhere"),
                preview.linked_bytes
            )?;
        }
    }
    for item in &preview.items {
        writeln!(out, "  {}  {} B", printable(&item.label), item.bytes)?;
        if let Some(path) = &item.path
            && !matches!(
                item.action,
                Action::Delete { .. } | Action::Trash { .. } | Action::Erase { .. }
            )
        {
            writeln!(out, "    {}  {}", t(zh, "目标", "Target"), printable(path))?;
        }
        show_action(out, &item.action, zh)?;
        if let Some(records) = item.records {
            writeln!(
                out,
                "    {} {}",
                t(zh, "将永久清除的记录数", "Records to erase permanently"),
                records
            )?;
        }
        writeln!(out, "    {}", printable(&item.reason))?;
        if let Some(restore) = &item.restore {
            writeln!(
                out,
                "    {} {}",
                t(zh, "恢复", "Restore"),
                printable(restore)
            )?;
        }
        for warning in &item.warnings {
            writeln!(out, "    ! {}", printable(warning))?
        }
    }
    for warning in &preview.warnings {
        writeln!(out, "! {}", printable(warning))?
    }
    writeln!(
        out,
        "{} {}  --yes --plan {}",
        t(zh, "过期时间", "Expires"),
        printable(&preview.expires_at),
        printable(&preview.plan_id)
    )?;
    Ok(())
}

fn show_things(
    out: &mut impl Write,
    things: &[Thing],
    verbose: bool,
    zh: bool,
    apps_only: bool,
) -> Result<()> {
    let mut number = 0;
    for thing in things {
        if apps_only && thing.kind != "app" {
            number += thing.items.iter().filter(|i| i.tier != Tier::Guide).count();
            continue;
        }
        writeln!(
            out,
            "[{}] {}  {} B",
            escaped(&thing.kind),
            escaped(&thing.title),
            thing.bytes
        )?;
        if let Some(path) = &thing.path {
            writeln!(out, "    {}", escaped(path))?
        }
        if let Some(detail) = &thing.detail {
            writeln!(out, "    {}", escaped(detail))?
        }
        for item in &thing.items {
            let tag = if item.tier == Tier::Guide {
                "   —".into()
            } else {
                number += 1;
                format!(
                    "{number:>4} [{}]",
                    if preselected(item) { "x" } else { " " }
                )
            };
            if let Some(records) = item.records {
                writeln!(
                    out,
                    "{tag} {}  {} {}",
                    escaped(&item.label),
                    records,
                    t(zh, "条记录", "records")
                )?;
            } else {
                writeln!(out, "{tag} {}  {} B", escaped(&item.label), item.bytes)?;
            }
            if verbose || item.tier != Tier::Guide {
                writeln!(out, "       {}", escaped(&item.reason))?;
                if let Some(path) = &item.path {
                    writeln!(out, "       {}", escaped(path))?
                }
                if let Some(restore) = &item.restore {
                    writeln!(
                        out,
                        "       {} {}",
                        t(zh, "恢复", "Restore"),
                        escaped(restore)
                    )?
                }
            }
            for warning in &item.warnings {
                writeln!(out, "       ! {}", escaped(warning))?
            }
        }
    }
    Ok(())
}

fn run_plan(
    args: &Args,
    root: &Path,
    options: &Options,
    id: &str,
    cancel: &AtomicBool,
    out: &mut impl Write,
) -> Result<u8> {
    let zh = options.zh;
    if args.cmd != "reclaim" {
        let preview = smd_engine::load_preview(root, id).map_err(Failure::stale)?;
        let snapshot = smd_engine::load(root, options)?
            .ok_or_else(|| Failure::stale(t(zh, "请重新预演", "Preview again")))?;
        let ids = specific(args, &snapshot, zh)?;
        let expected = ids.iter().collect::<HashSet<_>>();
        let actual = preview.items.iter().map(|i| &i.id).collect::<HashSet<_>>();
        if snapshot.generation != preview.generation
            || expected != actual
            || actual.len() != preview.items.len()
        {
            return Err(Failure::stale(t(
                zh,
                "目标与预演不符",
                "Target does not match the preview",
            )));
        }
    }
    let outcomes = smd_engine::execute(root, id, cancel, |event| {
        if !args.json {
            eprintln!("{}  {}", escaped(&event.status), escaped(&event.label));
        }
    })
    .map_err(Failure::stale)?;
    if args.json {
        emit(out, &outcomes)?
    } else {
        for row in &outcomes {
            writeln!(
                out,
                "{}  {}  {}",
                escaped(&row.status),
                escaped(&row.label),
                escaped(&row.message)
            )?
        }
    }
    Ok(if outcomes.iter().any(|row| row.status != "done") {
        3
    } else {
        0
    })
}

pub fn run(
    args: &Args,
    root: &Path,
    options: &Options,
    cancel: &AtomicBool,
    out: &mut impl Write,
) -> Result<u8> {
    let zh = options.zh;
    if let Some(plan) = &args.plan {
        return run_plan(args, root, options, plan, cancel, out);
    }
    let cached = if args.rescan || args.cmd == "things" {
        None
    } else {
        smd_engine::load(root, options)?
    };
    let snapshot = match cached {
        Some(snapshot) => snapshot,
        None if args.numbered() => {
            return Err(Failure::stale(t(
                zh,
                "请先在同一范围运行 smd things，再按编号选择",
                "Run smd things for the same scope before selecting by number",
            )));
        }
        None => smd_engine::inspect(root, options, cancel)?,
    };
    let report = &snapshot.report;
    match args.cmd.as_str() {
        "things" => {
            if args.json {
                emit(out, report)?
            } else {
                writeln!(
                    out,
                    "{} {} B   {} {} B   {} {} B",
                    t(zh, "卷容量", "Volume"),
                    report.volume_total,
                    t(zh, "可用", "Free"),
                    report.volume_free,
                    t(zh, "已扫描", "Scanned"),
                    report.scanned
                )?;
                show_things(out, &report.things, args.verbose, zh, false)?;
            }
        }
        "apps" => {
            let apps = report
                .things
                .iter()
                .filter(|thing| thing.kind == "app")
                .collect::<Vec<_>>();
            if args.json {
                emit(out, &apps)?
            } else if apps.is_empty() {
                writeln!(out, "{}", t(zh, "未识别到应用", "No applications detected"))?
            } else {
                show_things(out, &report.things, true, zh, true)?
            }
        }
        _ => {
            let ids = if args.cmd == "reclaim" {
                selection(args, report, zh)?
            } else {
                specific(args, &snapshot, zh)?
            };
            let preview = smd_engine::preview(&snapshot, &ids).map_err(Failure::stale)?;
            if args.json {
                emit(out, &preview)?
            } else {
                show_preview(out, &preview, zh)?;
            }
        }
    }
    Ok(partial(snapshot.index.summary.errors, zh))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report() -> Report {
        let row = |id: &str, tier: Tier| Item {
            id: id.into(),
            tier,
            preselected: true,
            ..Item::default()
        };
        Report {
            created_at: "2026-01-01T00:00:00Z".into(),
            volume_total: 0,
            volume_free: 0,
            scanned: 0,
            language: None,
            things: vec![
                Thing {
                    items: vec![row("guide", Tier::Guide), row("project", Tier::Regenerable)],
                    ..Thing::default()
                },
                Thing {
                    kind: "app".into(),
                    items: vec![row("app", Tier::Yours), row("private", Tier::Erase)],
                    ..Thing::default()
                },
            ],
        }
    }

    #[test]
    fn guides_are_not_numbered_and_erasure_is_never_selected_by_default() {
        let report = report();
        let args = Args::default();
        let selected = selection(&args, &report, false).unwrap();
        assert_eq!(selected, ["project"]);
        let mut buffer = Vec::new();
        show_things(&mut buffer, &report.things, true, false, true).unwrap();
        let labels = String::from_utf8(buffer).unwrap();
        assert!(labels.contains("2 [ ]") && labels.contains("3 [ ]"));
    }

    #[test]
    fn explicit_selection_replaces_defaults_and_remove_is_last() {
        let report = report();
        let args = Args {
            select: Some(vec![1]),
            add: vec![1, 3],
            remove: vec![1],
            ..Args::default()
        };
        assert_eq!(selection(&args, &report, false).unwrap(), ["private"]);
        let invalid = Args {
            add: vec![4],
            ..Args::default()
        };
        assert_eq!(selection(&invalid, &report, false).unwrap_err().code, 2);
    }

    #[test]
    fn duplicate_ids_are_ambiguous_even_when_they_have_different_numbers() {
        let mut report = report();
        report.things[1].items[0].id = "project".into();
        assert_eq!(
            selection(&Args::default(), &report, true).unwrap_err().code,
            4
        );
    }

    #[test]
    fn text_preview_spells_out_every_target_and_never_emits_sql_or_terminal_controls() {
        let command = Action::Command {
            argv: vec![
                "uv".into(),
                "cache".into(),
                "clean".into(),
                "a b".into(),
                "a\"b".into(),
            ],
            cwd: Some("/temp/work\tdir".into()),
        };
        let preview = smd_engine::Preview {
            plan_id: "test-plan".into(),
            generation: "a".into(),
            expires_at: "later".into(),
            items: vec![
                Item {
                    label: "Python\ncaches".into(),
                    action: Action::DeleteAll {
                        paths: vec!["/a/.ruff_cache".into(), "/b/.pytest_cache".into()],
                    },
                    ..Item::default()
                },
                Item {
                    label: "Cache".into(),
                    path: Some("/uv/cache".into()),
                    action: Action::Compound {
                        actions: vec![
                            command,
                            Action::Compound {
                                actions: vec![
                                    Action::Delete {
                                        path: "/p/.venv".into(),
                                    },
                                    Action::Trash {
                                        path: "/media/\x1b[31mfile".into(),
                                    },
                                ],
                            },
                        ],
                    },
                    ..Item::default()
                },
                Item {
                    label: "History".into(),
                    records: Some(7),
                    action: Action::Erase {
                        db: "/profile/History".into(),
                        sql: vec!["DELETE FROM sensitive".into()],
                    },
                    ..Item::default()
                },
            ],
            warnings: vec!["Warning\r\u{202e}".into()],
            freed: 0,
            recycled_bytes: 0,
            linked_bytes: 0,
        };
        for zh in [false, true] {
            let mut out = Vec::new();
            show_preview(&mut out, &preview, zh).unwrap();
            let text = String::from_utf8(out).unwrap();
            for part in [
                "/a/.ruff_cache",
                "/b/.pytest_cache",
                "/uv/cache",
                r#""uv" "cache" "clean" "a b" "a\"b""#,
                r"/temp/work\tdir",
                "/p/.venv",
                r"/media/\u{1b}[31mfile",
                "/profile/History",
                r"Python\ncaches",
                r"Warning\r\u{202e}",
                "--yes --plan test-plan",
                t(zh, "工作目录", "Working directory"),
                t(zh, "永久清除数据库记录", "Erase records permanently"),
                t(zh, "不可撤销", "permanent"),
            ] {
                assert!(text.contains(part), "missing {part:?} in {text}");
            }
            assert!(!text.contains("DELETE FROM") && !text.contains("sensitive"));
            assert!(!text.contains('\u{202e}'));
            assert!(text.chars().all(|c| c == '\n' || !c.is_control()));
        }
    }

    #[test]
    fn tool_without_explicit_cwd_uses_a_private_working_directory() {
        let mut out = Vec::new();
        show_action(
            &mut out,
            &Action::Command {
                argv: vec!["bun".into(), "pm".into(), "cache".into(), "rm".into()],
                cwd: None,
            },
            false,
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("Isolated temporary directory") && text.contains("permanent"));
    }

    #[test]
    fn hibernation_rejects_missing_evidence_risky_warnings_and_hidden_source() {
        let project = std::env::temp_dir().join(format!("smd-preview-{}", std::process::id()));
        let dir = project.join("node_modules");
        let n = |path: PathBuf, is_dir: bool, id: u128| smd_core::Node {
            path,
            is_dir,
            id,
            links: 1,
            bytes: 1024,
            logical: 1024,
            modified: 1_800_000_000,
            incomplete: false,
        };
        let mut index = smd_core::Index {
            root: project.clone(),
            summary: Default::default(),
            volume_total: 1,
            volume_free: 1,
            volume_id: "test".into(),
            entries: vec![
                n(dir.clone(), true, 1),
                n(dir.join("output.bin"), false, 2),
                n(project.join("package-lock.json"), false, 3),
                n(project.join("package.json"), false, 4),
            ],
        };
        index.entries.sort_by(|a, b| a.path.cmp(&b.path));
        let path = dir.to_str().unwrap().to_owned();
        let row = Item {
            id: format!("art:{path}"),
            path: Some(path.clone()),
            action: Action::Delete { path },
            restore: Some("npm ci".into()),
            tier: Tier::Regenerable,
            warnings: vec!["Changed within seven days or time unknown".into()],
            ..Item::default()
        };
        assert!(hibernatable(&index, &project, &row));
        for bad in [
            Item {
                restore: None,
                ..row.clone()
            },
            Item {
                restore: Some("npm install".into()),
                ..row.clone()
            },
            Item {
                warnings: vec!["含用户源码".into()],
                ..row.clone()
            },
            Item {
                warnings: vec!["Data is shared with other files".into()],
                ..row.clone()
            },
            Item {
                action: Action::DeleteAll { paths: vec![] },
                ..row.clone()
            },
            Item {
                tier: Tier::Guide,
                ..row.clone()
            },
        ] {
            assert!(!hibernatable(&index, &project, &bad));
        }
        let mut unsafe_index = index.clone();
        unsafe_index.entries[1].path = dir.join("manual.py");
        assert!(!hibernatable(&unsafe_index, &project, &row));
        unsafe_index.entries[1] = n(dir.join("output.bin"), false, 2);
        unsafe_index.entries[1].links = 2;
        assert!(!hibernatable(&unsafe_index, &project, &row));
        unsafe_index.entries[1].links = 1;
        unsafe_index.entries[0].incomplete = true;
        assert!(!hibernatable(&unsafe_index, &project, &row));
        index
            .entries
            .retain(|n| !n.path.ends_with("package-lock.json"));
        assert!(!hibernatable(&index, &project, &row));
    }
}
