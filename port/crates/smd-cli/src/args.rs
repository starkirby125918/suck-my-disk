use std::collections::HashSet;
use std::ffi::OsString;
use std::path::PathBuf;

pub const HELP: &str = "smd — read-only scans and explicit cleanup plans

  smd scan <dir>... [--threads N]
  smd top [path] [-n N] [--rescan]
  smd bench [dir] [--threads N]
  smd things [volume] [--days N] [--threads N] [--rescan] [-v]
  smd apps [--rescan]
  smd reclaim [volume] [--select 1,2] [--add 3] [--remove 4]
  smd hibernate <project>   | smd wake <project>
  smd uninstall <app> [--keep-app]
  smd journal | smd history | smd volumes
  smd restore <recovery-id> [--root <dir>] [--yes --plan <id>]
  smd update [--channel stable|beta] [--from <mirror>] [--stage <new-directory> | --install --yes]
  smd update --check <bundle> [--stage <new-directory>]
  smd --version | smd --help

Use --root <dir> for a report scope, --json for machine output, -- before dash-prefixed names.
Reports default to your home directory. Numbered selections require the same cached report.
Cleanup commands preview by default (--dry-run). To confirm, repeat with --yes --plan <id>
and the same root, omitting selection numbers. Wake only shows restore instructions.
Restore uses a journal recovery ID, never a path. Without a receipt use the system Trash.
Update checks use GitHub Releases by default. --from reads a local signed mirror.
Updates require a built-in verification key. Staging never launches or replaces the app.
Exit codes are 0 success, 1 I/O error, 2 invalid arguments, 3 partial, 4 unsupported or stale, 130 interrupted.
Intentionally skipped links and special entries do not cause exit code 3.";

pub const HELP_ZH: &str = "smd — 只读扫描与显式确认的清理计划

  smd scan <目录>... [--threads N]
  smd top [路径] [-n N] [--rescan]
  smd bench [目录] [--threads N]
  smd things [卷根] [--days N] [--threads N] [--rescan] [-v]
  smd apps [--rescan]
  smd reclaim [卷根] [--select 1,2] [--add 3] [--remove 4]
  smd hibernate <项目>   | smd wake <项目>
  smd uninstall <应用> [--keep-app]
  smd journal | smd history | smd volumes
  smd restore <还原编号> [--root <目录>] [--yes --plan <编号>]
  smd update [--channel stable|beta] [--from <本地镜像>] [--stage <新目录> | --install --yes]
  smd update --check <本地更新包目录> [--stage <新目录>]
  smd --version | smd --help

用 --root <目录> 设置报告范围，--json 输出机器可读数据，-- 后可传入短横线开头的名称。
报告默认扫描主目录。按编号选择须使用同一份已缓存的报告。
清理命令默认预演（--dry-run）。确认时保留原目录参数，去掉选择编号，追加 --yes --plan <编号>。
还原编号来自 journal，不能指定任意路径。没有凭据时请通过系统回收站还原。
默认只检查 GitHub Releases。--from 只读本地镜像。所有更新须通过内置公钥验签。
使用 --stage 解包到新目录后不会启动或替换程序。
wake 只显示恢复说明。退出码 0 成功，1 读写错误，2 参数错误，3 部分完成，4 不支持或已过期，130 中断。
按规则跳过链接等项目不会触发退出码 3。";

#[derive(Debug, Default)]
pub struct Args {
    pub cmd: String,
    pub paths: Vec<PathBuf>,
    pub root: Option<PathBuf>,
    pub bundle: Option<PathBuf>,
    pub stage: Option<PathBuf>,
    pub mirror: Option<PathBuf>,
    pub channel: Option<smd_engine::update::Channel>,
    pub install: bool,
    pub json: bool,
    pub verbose: bool,
    pub rescan: bool,
    pub keep_app: bool,
    pub threads: Option<usize>,
    pub days: Option<u32>,
    pub count: Option<usize>,
    pub select: Option<Vec<usize>>,
    pub add: Vec<usize>,
    pub remove: Vec<usize>,
    pub plan: Option<String>,
}

fn positive(value: &str) -> Option<usize> {
    if !value.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    value.parse().ok().filter(|&n| n > 0)
}

fn numbers(value: OsString) -> Option<Vec<usize>> {
    let mut seen = HashSet::new();
    value
        .to_str()?
        .split(',')
        .map(|s| positive(s).filter(|&n| seen.insert(n)))
        .collect()
}

impl Args {
    pub fn numbered(&self) -> bool {
        self.select.is_some() || !self.add.is_empty() || !self.remove.is_empty()
    }

    pub fn parse(mut input: impl Iterator<Item = OsString>) -> Option<Self> {
        let command = input.next()?.into_string().ok()?;
        let mut result = Self {
            cmd: command,
            ..Default::default()
        };
        let cmd = result.cmd.as_str();
        let max = match cmd {
            "--help" | "-h" | "help" | "--version" | "-V" => {
                return input.next().is_none().then_some(result);
            }
            "scan" => usize::MAX,
            "top" | "bench" | "things" | "reclaim" | "hibernate" | "wake" | "uninstall"
            | "restore" => 1,
            "journal" | "history" | "apps" | "volumes" | "update" => 0,
            _ => return None,
        };
        let cleanup = matches!(cmd, "reclaim" | "hibernate" | "uninstall");
        let report = matches!(cmd, "things" | "apps") || cleanup;
        let mut options = true;
        let mut seen = HashSet::new();
        while let Some(arg) = input.next() {
            if arg.is_empty() {
                return None;
            }
            if !options || !arg.as_encoded_bytes().starts_with(b"-") {
                if result.paths.len() >= max {
                    return None;
                }
                result.paths.push(arg.into());
                continue;
            }
            let key = arg.to_str()?;
            if !seen.insert(key.to_owned()) {
                return None;
            }
            match key {
                "--" => options = false,
                "--help" | "-h"
                    if seen.len() == 1 && result.paths.is_empty() && input.next().is_none() =>
                {
                    return Some(Self {
                        cmd: "help".into(),
                        ..Default::default()
                    });
                }
                "--json" => result.json = true,
                "-v" if cmd == "things" => result.verbose = true,
                "--root" if !matches!(cmd, "volumes" | "update") => {
                    let path = input.next()?;
                    if path.is_empty() || path.as_encoded_bytes().starts_with(b"-") {
                        return None;
                    }
                    result.root = Some(path.into());
                }
                "--channel" if cmd == "update" => {
                    result.channel = Some(match input.next()?.to_str()? {
                        "stable" => smd_engine::update::Channel::Stable,
                        "beta" => smd_engine::update::Channel::Beta,
                        _ => return None,
                    })
                }
                "--install" if cmd == "update" => result.install = true,
                "--yes" if cmd == "update" => {}
                "--check" | "--stage" | "--from" if cmd == "update" => {
                    let path = input.next()?;
                    if path.is_empty() || path.as_encoded_bytes().starts_with(b"-") {
                        return None;
                    }
                    if key == "--check" {
                        result.bundle = Some(path.into())
                    } else if key == "--from" {
                        result.mirror = Some(path.into())
                    } else {
                        result.stage = Some(path.into())
                    }
                }
                "--threads" if report || matches!(cmd, "scan" | "bench" | "top") => {
                    result.threads = Some(positive(input.next()?.to_str()?).filter(|&n| n <= 64)?);
                }
                "--days" if report => {
                    result.days = Some(positive(input.next()?.to_str()?)?.try_into().ok()?)
                }
                "-n" if cmd == "top" => result.count = Some(positive(input.next()?.to_str()?)?),
                "--rescan" if report || cmd == "top" => result.rescan = true,
                "--keep-app" if cmd == "uninstall" => result.keep_app = true,
                "--select" if cmd == "reclaim" => result.select = Some(numbers(input.next()?)?),
                "--add" if cmd == "reclaim" => result.add = numbers(input.next()?)?,
                "--remove" if cmd == "reclaim" => result.remove = numbers(input.next()?)?,
                "--yes" | "--dry-run" if cleanup || cmd == "restore" => {}
                "--plan" if cleanup || cmd == "restore" => {
                    let id = input.next()?.into_string().ok()?;
                    if id.is_empty()
                        || id.starts_with('-')
                        || id.len() > 128
                        || !id
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                    {
                        return None;
                    }
                    result.plan = Some(id);
                }
                _ => return None,
            }
        }
        let supplied = !result.paths.is_empty();
        if cmd == "restore"
            && result
                .paths
                .first()
                .and_then(|p| p.to_str())
                .is_none_or(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return None;
        }
        if (matches!(cmd, "hibernate" | "wake" | "uninstall") && !supplied)
            || (cmd == "update"
                && (result.install && result.stage.is_some()
                    || result.bundle.is_some()
                        && (result.install || result.mirror.is_some() || result.channel.is_some())))
            || (cmd == "scan" && !supplied && result.root.is_none())
            || (matches!(cmd, "scan" | "bench" | "things" | "reclaim")
                && supplied
                && result.root.is_some())
            || (result.numbered() && result.rescan)
            || (result.plan.is_some() || result.install) != seen.contains("--yes")
            || (result.plan.is_some()
                && (result.numbered()
                    || result.rescan
                    || seen.contains("--dry-run")
                    || result.threads.is_some()))
        {
            return None;
        }
        Some(result)
    }
}
