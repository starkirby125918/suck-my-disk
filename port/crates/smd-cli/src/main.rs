use smd_core::Summary;
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

const HELP: &str = "smd — read-only disk scanner

  smd scan <dir> [--json]
  smd scan [--json] -- <dir>
  smd --version
  smd --help

Supply one directory. Use -- before names starting with a dash.
Exit codes are 0 for success, 1 for I/O failure, 2 for invalid arguments and 3 for a partial scan.
Skipped links and other intentionally excluded entries do not cause exit code 3.";
const HELP_ZH: &str = "smd — 只读磁盘扫描

  smd scan <dir> [--json]
  smd scan [--json] -- <dir>
  smd --version
  smd --help

请指定一个目录。目录名以短横线开头时，在目录名前加 --。
退出码 0 表示扫描成功，1 表示读写失败，2 表示参数错误，3 表示部分扫描。
按规则跳过链接等项目不会触发退出码 3。";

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

enum Action {
    Version,
    Help,
    Scan { root: PathBuf, json: bool },
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Action> {
    match args.next()?.to_str()? {
        "--version" | "-V" => return args.next().is_none().then_some(Action::Version),
        "--help" | "-h" | "help" => return args.next().is_none().then_some(Action::Help),
        "scan" => {}
        _ => return None,
    }
    let mut root = None;
    let mut json = false;
    let mut options = true;
    while let Some(arg) = args.next() {
        if options && arg == "--" {
            options = false;
        } else if options && (arg == "--help" || arg == "-h") && root.is_none() && !json {
            return args.next().is_none().then_some(Action::Help);
        } else if options && arg == "--json" && !json {
            json = true;
        } else if arg.is_empty()
            || root.is_some()
            || (options && arg.as_encoded_bytes().starts_with(b"-"))
        {
            return None;
        } else {
            root = Some(PathBuf::from(arg));
        }
    }
    Some(Action::Scan { root: root?, json })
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

fn run(zh: bool) -> io::Result<ExitCode> {
    let help = if zh { HELP_ZH } else { HELP };
    let mut out = io::stdout().lock();
    match parse(env::args_os().skip(1)) {
        Some(Action::Version) => writeln!(out, "smd {}", env!("CARGO_PKG_VERSION"))?,
        Some(Action::Help) => writeln!(out, "{help}")?,
        Some(Action::Scan { root, json }) => {
            let summary = smd_platform::scan(&root)?;
            print_summary(&mut out, &summary, json, zh)?;
            if summary.errors != 0 {
                let message = if zh {
                    "部分目录或文件无法读取或计量"
                } else {
                    "Some entries could not be read or measured"
                };
                eprintln!("smd: {message}");
                return Ok(ExitCode::from(3));
            }
        }
        None => {
            let error = if zh {
                "参数错误"
            } else {
                "Invalid arguments"
            };
            eprintln!("smd: {error}\n{help}");
            return Ok(ExitCode::from(2));
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    let zh = chinese();
    run(zh).unwrap_or_else(|error| {
        let message = if zh { "读写失败" } else { "I/O failure" };
        eprintln!("smd: {message} ({error})");
        ExitCode::FAILURE
    })
}
