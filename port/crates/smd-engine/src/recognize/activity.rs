//! Extra local activity timestamps from coding-agent sessions and shell history.
//! Only paths and timestamps are retained. Raw history is parsed in memory;
//! prompts, commands and file contents are never copied into reports.
//! Missing sources simply contribute nothing.
use super::{Context, DAY};
use std::path::{Path, PathBuf};

const CODEX_FILES: usize = 4096;
const CODEX_HEAD: usize = 8192;
const HISTORY_LIMIT: usize = 8 * 1024 * 1024;
const CODEX_DAYS: i64 = 400;

pub(super) struct ActivitySignals {
    hits: Vec<(PathBuf, i64, &'static str)>,
}

impl ActivitySignals {
    pub(super) fn load(ctx: &Context<'_>) -> Self {
        let mut hits = Vec::new();
        if ctx.external || ctx.protected_root {
            return Self { hits };
        }
        let root = ctx.index.root.as_path();
        load_codex(ctx, root, &mut hits);
        load_history(ctx, root, &mut hits);
        Self { hits }
    }

    /// The latest path-backed signal for a project or one of its descendants.
    pub(super) fn latest(&self, project: &Path) -> Option<(i64, &'static str)> {
        let mut best: Option<(i64, &'static str)> = None;
        for (path, stamp, source) in &self.hits {
            if (*path == project || path.starts_with(project))
                && best.is_none_or(|(at, _)| *stamp > at)
            {
                best = Some((*stamp, *source));
            }
        }
        best
    }
}

fn load_codex(ctx: &Context<'_>, root: &Path, hits: &mut Vec<(PathBuf, i64, &'static str)>) {
    let dir = root.join(".codex").join("sessions");
    let since = ctx.now.saturating_sub(CODEX_DAYS * DAY);
    let mut seen = 0usize;
    for node in ctx.below(&dir) {
        if node.is_dir || node.incomplete || node.links != 1 || node.modified < since {
            continue;
        }
        let Some(name) = node.path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !(name.ends_with(".jsonl") || name.ends_with(".json")) {
            continue;
        }
        if seen >= CODEX_FILES {
            break;
        }
        seen += 1;
        let Some(head) = ctx.read(node, CODEX_HEAD) else {
            continue;
        };
        if let Some(cwd) = codex_cwd(&head)
            && cwd.is_absolute()
        {
            hits.push((cwd, node.modified, "Codex"));
        }
    }
}

fn load_history(ctx: &Context<'_>, root: &Path, hits: &mut Vec<(PathBuf, i64, &'static str)>) {
    let mut files: Vec<(PathBuf, HistoryKind)> = vec![
        (root.join(".zsh_history"), HistoryKind::Zsh),
        (
            root.join(".local")
                .join("share")
                .join("fish")
                .join("fish_history"),
            HistoryKind::Fish,
        ),
        (root.join(".bash_history"), HistoryKind::Plain),
    ];
    if cfg!(windows) {
        let ps = root
            .join("AppData")
            .join("Roaming")
            .join("Microsoft")
            .join("Windows")
            .join("PowerShell")
            .join("PSReadLine")
            .join("ConsoleHost_history.txt");
        files.push((ps, HistoryKind::Plain));
    }
    for (path, kind) in files {
        let Some(node) = ctx.node(&path) else {
            continue;
        };
        if node.is_dir || node.logical as usize > HISTORY_LIMIT {
            continue;
        }
        let Some(bytes) = ctx.read(node, HISTORY_LIMIT) else {
            continue;
        };
        let mut paths = Vec::new();
        let mut timed: Vec<(PathBuf, i64)> = Vec::new();
        match kind {
            HistoryKind::Zsh => zsh_hits(&bytes, root, &mut timed),
            HistoryKind::Fish => fish_hits(&bytes, root, &mut timed),
            HistoryKind::Plain => paths = plain_cd_paths(&bytes, root),
        }
        for (path, stamp) in timed {
            if stamp > 0 {
                hits.push((path, stamp, "shell"));
            }
        }
        if node.modified > 0 {
            for path in paths {
                hits.push((path, node.modified, "shell"));
            }
        }
    }
}

enum HistoryKind {
    Zsh,
    Fish,
    Plain,
}

fn codex_cwd(head: &[u8]) -> Option<PathBuf> {
    let key = b"\"cwd\"";
    let mut offset = 0usize;
    while let Some(at) = find(&head[offset..], key) {
        let mut i = offset + at + key.len();
        while head.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if head.get(i) != Some(&b':') {
            offset = i;
            continue;
        }
        i += 1;
        while head.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        if head.get(i) != Some(&b'"') {
            offset = i;
            continue;
        }
        let start = i;
        i += 1;
        let mut escaped = false;
        while i < head.len() {
            let byte = head[i];
            if escaped {
                escaped = false;
            } else if byte == b'\\' {
                escaped = true;
            } else if byte == b'"' {
                return serde_json::from_slice::<String>(&head[start..=i])
                    .ok()
                    .map(PathBuf::from);
            }
            i += 1;
        }
        return None;
    }
    None
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn expand(raw: &str, home: &Path) -> Option<PathBuf> {
    let raw = raw.trim();
    let raw = if raw.len() >= 2 {
        let first = raw.as_bytes()[0];
        let last = raw.as_bytes()[raw.len() - 1];
        if (first == b'"' && last == b'"') || (first == b'\'' && last == b'\'') {
            &raw[1..raw.len() - 1]
        } else {
            raw
        }
    } else {
        raw
    };
    if raw.is_empty() || raw.chars().any(char::is_control) || raw.starts_with('-') {
        return None;
    }
    let path = if raw == "~" {
        home.to_path_buf()
    } else if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.join(rest)
    } else if raw.starts_with('~') {
        return None;
    } else {
        PathBuf::from(raw)
    };
    path.is_absolute().then_some(path)
}

fn cd_target(command: &str) -> Option<&str> {
    let rest = command.strip_prefix("cd ")?.trim();
    let rest = rest.strip_prefix("-- ").unwrap_or(rest).trim();
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    Some(rest)
}

fn zsh_hits(bytes: &[u8], home: &Path, out: &mut Vec<(PathBuf, i64)>) {
    let text = String::from_utf8_lossy(bytes);
    for line in text.lines() {
        let Some(line) = line.strip_prefix(": ") else {
            continue;
        };
        let Some((meta, command)) = line.split_once(';') else {
            continue;
        };
        let Some(stamp) = meta.split(':').next().and_then(|s| s.parse::<i64>().ok()) else {
            continue;
        };
        let Some(target) = cd_target(command.trim()) else {
            continue;
        };
        if let Some(path) = expand(target, home) {
            out.push((path, stamp));
        }
    }
}

fn fish_hits(bytes: &[u8], home: &Path, out: &mut Vec<(PathBuf, i64)>) {
    let text = String::from_utf8_lossy(bytes);
    let mut command: Option<(String, Option<i64>)> = None;
    let mut in_paths = false;
    let flush = |command: &mut Option<(String, Option<i64>)>, out: &mut Vec<(PathBuf, i64)>| {
        if let Some((cmd, Some(when))) = command.take()
            && let Some(target) = cd_target(&cmd)
            && let Some(path) = expand(target, home)
        {
            out.push((path, when));
        }
    };
    for line in text.lines() {
        if let Some(cmd) = line.strip_prefix("- cmd: ") {
            flush(&mut command, out);
            command = Some((cmd.to_owned(), None));
            in_paths = false;
        } else if let Some(when) = line.strip_prefix("  when: ") {
            if let Some((_, timestamp)) = command.as_mut() {
                *timestamp = when.parse::<i64>().ok();
            }
        } else if line == "  paths:" {
            in_paths = true;
        } else if in_paths {
            if let Some(raw) = line.strip_prefix("    - ")
                && let Some((_, Some(when))) = command.as_ref()
                && let Some(path) = expand(raw, home)
            {
                out.push((path, *when));
            } else if !line.starts_with(' ') {
                in_paths = false;
            }
        }
    }
    flush(&mut command, out);
}

fn plain_cd_paths(bytes: &[u8], home: &Path) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        let rest = if let Some(rest) = lower.strip_prefix("cd ") {
            &line[line.len() - rest.len()..]
        } else if let Some(rest) = lower.strip_prefix("set-location ") {
            &line[line.len() - rest.len()..]
        } else if let Some(rest) = lower.strip_prefix("push-location ") {
            &line[line.len() - rest.len()..]
        } else {
            continue;
        };
        let rest = rest.trim();
        if rest.is_empty() || rest.starts_with('-') {
            continue;
        }
        if let Some(path) = expand(rest, home) {
            out.push(path);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(r"C:\home\me")
        } else {
            PathBuf::from("/home/me")
        }
    }

    #[test]
    fn codex_cwd_decodes_json_escapes_and_skips_other_fields() {
        let project = home().join("my project");
        let line = serde_json::to_vec(&serde_json::json!({
            "type": "session",
            "payload": {"cwd": project.to_string_lossy()}
        }))
        .unwrap();
        assert_eq!(codex_cwd(&line), Some(project));
        assert_eq!(codex_cwd(b"{\"cwd\":42}"), None);
    }

    #[test]
    fn shell_parsers_keep_only_absolute_cd_paths() {
        let home = home();
        let mut timed = Vec::new();
        zsh_hits(
            b": 1700000000:0;cd ~/proj\n: 1700000001:0;ls ~/other\n",
            &home,
            &mut timed,
        );
        assert_eq!(timed, vec![(home.join("proj"), 1700000000)]);
        timed.clear();
        let one = home.join("one");
        let two = home.join("two");
        let fish = format!(
            "- cmd: cd {}\n  when: 1700000002\n- cmd: cd relative\n  when: 1700000003\n  paths:\n    - {}\n",
            one.display(),
            two.display()
        );
        fish_hits(fish.as_bytes(), &home, &mut timed);
        assert_eq!(timed, vec![(one.clone(), 1700000002), (two, 1700000003)]);
        let spaced = home.join("space dir");
        let plain = format!(
            "cd ~/proj\nSet-Location '{}'\npush-location relative\nls /tmp\n",
            spaced.display()
        );
        let paths = plain_cd_paths(plain.as_bytes(), &home);
        assert_eq!(paths, vec![home.join("proj"), spaced]);
    }
}
