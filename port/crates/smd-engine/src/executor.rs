//! An expiring, one-shot preview is the only way to enter the executor.
//! Recompute actions from a fresh scan. Cached paths never authorize a write.
use crate::{
    guard,
    model::*,
    store::{self, digest, msg, now},
};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use smd_core::{Index, Node};
use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

const STALE: &str = "Target or report changed. Preview again. / 目标或报告已变化，请重新预演";
const BLOCKED: &str = "Protected, in use or unverified / 受保护、正在使用或无法确认";
const CANCEL: &str = "Stopped / 已停止";

#[derive(Serialize, Deserialize)]
struct Plan {
    salt: String,
    scope: String,
    issued: i64,
    options: Options,
    preview: Preview,
    proof: BTreeMap<String, String>,
    tools: BTreeMap<String, String>,
}

fn node<'a>(index: &'a Index, path: &Path) -> Result<&'a Node, String> {
    let pos = index
        .entries
        .binary_search_by(|n| n.path.as_path().cmp(path))
        .map_err(|_| STALE)?;
    let n = &index.entries[pos];
    if n.incomplete
        || n.id == 0
        || n.links == 0
        || !path.starts_with(&index.root)
        || path == index.root
        || guard::denied(path)
    {
        return Err(BLOCKED.into());
    }
    Ok(n)
}

enum Step<'a> {
    Recycle(&'a Path),
    Tool(&'a Path),
    Records(&'a str, &'a [String]),
}

impl<'a> Step<'a> {
    fn path(&self) -> &'a Path {
        match self {
            Self::Recycle(p) | Self::Tool(p) => p,
            Self::Records(db, _) => Path::new(*db),
        }
    }
}

fn steps(item: &Item) -> Result<Vec<Step<'_>>, String> {
    let mut out = Vec::new();
    let actions = match &item.action {
        Action::Compound { actions } => actions.as_slice(),
        single => std::slice::from_ref(single),
    };
    for action in actions {
        match action {
            Action::Delete { path } if item.tier == Tier::Regenerable => {
                out.push(Step::Recycle(Path::new(path)))
            }
            Action::Trash { path } if item.tier == Tier::Yours => {
                out.push(Step::Recycle(Path::new(path)))
            }
            Action::DeleteAll { paths } if matches!(item.tier, Tier::Regenerable | Tier::Erase) => {
                out.extend(paths.iter().map(|p| Step::Recycle(Path::new(p))));
            }
            Action::Command { .. } if item.tier == Tier::Regenerable => {
                out.push(Step::Tool(Path::new(item.path.as_deref().ok_or(BLOCKED)?)))
            }
            Action::Erase { db, sql } if item.tier == Tier::Erase && !item.preselected => {
                out.push(Step::Records(db, sql))
            }
            _ => return Err(BLOCKED.into()),
        }
    }
    if out.is_empty() {
        return Err(BLOCKED.into());
    }
    Ok(out)
}

fn select(report: &Report, ids: &[String]) -> Result<Vec<Item>, String> {
    let want = ids.iter().collect::<HashSet<_>>();
    let mut seen = HashSet::new();
    let mut chosen = vec![];
    for item in report
        .things
        .iter()
        .flat_map(|t| &t.items)
        .filter(|i| want.contains(&i.id))
    {
        if item.tier == Tier::Guide || !seen.insert(&item.id) {
            return Err(STALE.into());
        }
        chosen.push(item);
    }
    if seen.len() != want.len() {
        return Err(STALE.into());
    }
    let covered = chosen
        .iter()
        .flat_map(|i| &i.covers)
        .collect::<HashSet<_>>();
    let result = chosen
        .iter()
        .filter(|i| !covered.contains(&i.id))
        .map(|i| (*i).clone())
        .collect::<Vec<_>>();
    let applied = result
        .iter()
        .flat_map(|i| &i.covers)
        .collect::<HashSet<_>>();
    if chosen
        .iter()
        .any(|i| covered.contains(&i.id) && !applied.contains(&i.id))
    {
        return Err(STALE.into());
    }
    let mut paths = Vec::<&Path>::new();
    for item in &result {
        for step in steps(item)? {
            let path = step.path();
            // Two operations on the same browser DB would invalidate each
            // other's verified metadata. Require separate previews.
            if paths
                .iter()
                .any(|other| path.starts_with(other) || other.starts_with(path))
            {
                return Err("Overlapping targets. Choose one. / 清理范围重叠，请只选一项".into());
            }
            paths.push(path);
        }
    }
    Ok(result)
}

fn proof(index: &Index, item: &Item) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(serde_json::to_vec(item).map_err(msg)?);
    let mut add = |n: &Node| {
        let raw = n.path.as_os_str().as_encoded_bytes();
        hash.update(raw.len().to_le_bytes());
        hash.update(raw);
        hash.update(n.id.to_le_bytes());
        hash.update(n.modified.to_le_bytes());
        hash.update(n.logical.to_le_bytes());
        hash.update(n.bytes.to_le_bytes());
        hash.update(n.links.to_le_bytes());
        hash.update([n.is_dir as u8, n.incomplete as u8]);
    };
    for step in steps(item)? {
        let path = step.path();
        let n = node(index, path)?;
        if guard::git_tracked(path) {
            return Err(BLOCKED.into());
        }
        for parent in path.ancestors().skip(1).take_while(|p| *p != index.root) {
            let i = index
                .entries
                .binary_search_by(|e| e.path.as_path().cmp(parent))
                .map_err(|_| STALE)?;
            let parent = &index.entries[i];
            if !parent.is_dir || parent.id == 0 {
                return Err(STALE.into());
            }
            // Siblings can legitimately change between preview and execution.
            add(&Node {
                modified: 0,
                logical: 0,
                bytes: 0,
                links: 0,
                incomplete: false,
                ..parent.clone()
            });
        }
        add(n);
        if n.is_dir {
            let first = index.entries.partition_point(|v| v.path <= path);
            for sub in index.entries[first..]
                .iter()
                .take_while(|v| v.path.starts_with(path))
            {
                if sub.incomplete || guard::denied(&sub.path) {
                    return Err(BLOCKED.into());
                }
                add(sub);
            }
        }
    }
    Ok(digest(hash.finalize()))
}

fn current(root: &Path, options: &Options, generation: &str) -> Result<(), String> {
    if !crate::load(root, options)?.is_some_and(|s| s.generation == generation) {
        return Err(STALE.into());
    }
    Ok(())
}

pub fn preview(snapshot: &Snapshot, ids: &[String]) -> Result<Preview, String> {
    let index = &snapshot.index;
    let _lock = store::lock(&index.volume_id)?;
    current(&index.root, &snapshot.options, &snapshot.generation)?;
    let items = select(&snapshot.report, ids)?;
    let mut tools = BTreeMap::new();
    let mut proofs = BTreeMap::new();
    let mut has_trash = false;
    let mut permanent = false;
    for item in &items {
        proofs.insert(item.id.clone(), proof(index, item)?);
        for step in steps(item)? {
            match step {
                Step::Recycle(_) => has_trash = true,
                Step::Tool(_) => {
                    permanent = true;
                    tools.insert(item.id.clone(), crate::tools::check(item, &index.root)?);
                }
                Step::Records(..) => permanent = true,
            }
        }
    }
    let zh = snapshot.options.zh;
    let mut warnings = Vec::new();
    if has_trash {
        warnings.push(if zh{"文件和可重建目录均移至回收站，清空前不释放空间。"}else{"Files and rebuildable folders go to the Trash. Space is retained until it is emptied."}.into());
    }
    if permanent {
        warnings.push(
            if zh {
                "工具命令和数据库记录清除无法撤销。"
            } else {
                "Tool cleanup and record erasure cannot be undone."
            }
            .into(),
        );
    }
    let issued = now();
    let expires = issued + 600;
    let mut plan = Plan {
        salt: uuid::Uuid::new_v4().to_string(),
        scope: store::scope(&index.root)?,
        issued,
        options: snapshot.options,
        preview: Preview {
            plan_id: String::new(),
            generation: snapshot.generation.clone(),
            expires_at: iso_time(expires),
            items,
            freed: 0,
            warnings,
        },
        tools,
        proof: proofs,
    };
    let body = serde_json::to_string(&plan).map_err(msg)?;
    let id = digest(&body);
    store::db()?
        .execute(
            "INSERT INTO plans VALUES(?1,?2,?3,?4)",
            params![id, plan.scope, expires, body],
        )
        .map_err(msg)?;
    plan.preview.plan_id = id;
    Ok(plan.preview)
}

fn fetch(root: &Path, id: &str) -> Result<Plan, String> {
    let key = store::scope(root)?;
    let body: String = store::db()?
        .query_row(
            "SELECT body FROM plans WHERE id=?1 AND scope=?2 AND expires>?3",
            params![id, key, now()],
            |r| r.get(0),
        )
        .optional()
        .map_err(msg)?
        .ok_or(STALE)?;
    if digest(&body) != id {
        return Err(STALE.into());
    }
    let mut p: Plan = serde_json::from_str(&body).map_err(msg)?;
    if p.scope != key || !(0..600).contains(&now().saturating_sub(p.issued)) {
        return Err(STALE.into());
    }
    current(root, &p.options, &p.preview.generation)?;
    p.preview.plan_id = id.to_string();
    Ok(p)
}

pub fn load_preview(root: &Path, plan_id: &str) -> Result<Preview, String> {
    Ok(fetch(root, plan_id)?.preview)
}

pub fn discard(root: &Path, plan_id: &str) -> Result<(), String> {
    let key = store::scope(root)?;
    store::db()?
        .execute(
            "DELETE FROM plans WHERE scope=?1 AND id=?2",
            params![key, plan_id],
        )
        .map_err(msg)?;
    Ok(())
}

fn processes() -> Result<System, String> {
    let mut sys = System::new().map_err(msg)?;
    let kind = ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_cwd(UpdateKind::Always)
        .with_exe(UpdateKind::Always);
    if sys.refresh_processes_specifics(ProcessesToUpdate::All, true, kind) == 0 {
        return Err(BLOCKED.into());
    }
    Ok(sys)
}

fn in_use(item: &Item, path: &Path) -> Result<(), String> {
    check_processes(&processes()?, item, path)
}

fn app_matches(item: &Item, program: &str) -> bool {
    let name = program.to_lowercase();
    let stem = name.trim_end_matches(".exe").trim_end_matches(".appimage");
    if (item.id.starts_with("uv:") && matches!(stem, "uv" | "uvx"))
        || (item.id == "cache:bun" && stem == "bun")
    {
        return true;
    }
    item.app.as_deref().is_some_and(|app| {
        let app = Path::new(app)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(app)
            .to_lowercase();
        stem == app
            || stem.starts_with(&format!("{app}-"))
            || stem == app.chars().take(15).collect::<String>()
            || (app == "chrome" && matches!(stem, "google-chrome" | "google-chrome-stable"))
            || (app == "msedge" && stem == "microsoft-edge")
            || (app == "brave" && stem == "brave-browser")
    })
}

fn check_processes(sys: &System, item: &Item, path: &Path) -> Result<(), String> {
    let owner = item.id.strip_prefix("apps:caches:").map(Path::new);
    let compare = |p: &Path| {
        #[cfg(windows)]
        {
            let lower = p.to_string_lossy().to_lowercase();
            let p = Path::new(lower.trim_start_matches(r"\\?\"));
            p.starts_with(path.to_string_lossy().to_lowercase())
                || owner.is_some_and(|root| p.starts_with(root.to_string_lossy().to_lowercase()))
        }
        #[cfg(unix)]
        {
            p.starts_with(path) || owner.is_some_and(|root| p.starts_with(root))
        }
    };
    for (pid, p) in sys.processes() {
        if pid.as_u32() == std::process::id() {
            continue;
        }
        if app_matches(item, &p.name().to_string_lossy())
            || p.exe().is_some_and(compare)
            || p.cwd().is_some_and(compare)
            || p.cmd().iter().any(|s| {
                compare(Path::new(s))
                    || s.to_str()
                        .and_then(|v| v.split_once('='))
                        .is_some_and(|(_, v)| compare(Path::new(v)))
            })
        {
            return Err(format!("{BLOCKED} (PID {})", pid.as_u32()));
        }
    }
    Ok(())
}

fn veto(item: &mut Item, available: Result<&System, &String>, zh: bool) {
    let Ok(steps) = steps(item) else {
        item.preselected = false;
        return;
    };
    if available.is_err()
        || available.is_ok_and(|sys| {
            steps
                .iter()
                .any(|s| check_processes(sys, item, s.path()).is_err())
        })
    {
        item.preselected = false;
        item.warnings.push(
            if zh {
                "无法确认进程空闲，未预选"
            } else {
                "Use by running processes could not be ruled out. Not preselected."
            }
            .into(),
        );
    }
}

pub(crate) fn guard_defaults(things: &mut [Thing], zh: bool) {
    let mut system = None;
    for item in things.iter_mut().flat_map(|t| &mut t.items) {
        if !matches!(item.tier, Tier::Regenerable | Tier::Lossless) {
            item.preselected = false;
            continue;
        }
        if item.preselected || item.id == "cache:bun" || item.id.starts_with("uv:") {
            veto(item, system.get_or_insert_with(processes).as_ref(), zh);
        }
    }
}

fn check_stop(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err(CANCEL.into())
    } else {
        Ok(())
    }
}

fn perform(
    scan: &Snapshot,
    item: &Item,
    plan: &Plan,
    cancel: &AtomicBool,
    out: &mut Outcome,
) -> Result<String, String> {
    let index = &scan.index;
    let matching = scan
        .report
        .things
        .iter()
        .flat_map(|t| &t.items)
        .filter(|i| i.id == item.id)
        .collect::<Vec<_>>();
    if matching.len() != 1
        || matching[0] != item
        || plan.proof.get(&item.id) != Some(&proof(index, item)?)
    {
        return Err(STALE.into());
    }
    let actions = steps(item)?;
    for step in &actions {
        check_stop(cancel)?;
        in_use(item, step.path())?;
    }
    run_steps(actions, cancel, out, |i, step| {
        let path = step.path();
        let entry = node(index, path)?;
        if store::scope(&index.root)? != plan.scope
            || guard::git_tracked(path)
            || smd_platform::fingerprint(path).map_err(msg)? != (index.volume_id.clone(), entry.id)
        {
            return Err(STALE.into());
        }
        if i > 0 {
            in_use(item, path)?;
        }
        check_stop(cancel)?;
        match step {
            Step::Recycle(_) => {
                smd_platform::recycle(index, entry).map_err(msg)?;
                Ok("Moved to Trash / 已移到回收站".to_owned())
            }
            Step::Tool(_) => {
                crate::tools::run(
                    item,
                    &index.root,
                    plan.tools.get(&item.id).ok_or(STALE)?,
                    cancel,
                )?;
                Ok("Tool completed / 工具已完成".to_owned())
            }
            Step::Records(db, sql) => crate::browser_db::erase(index, item, db, sql, cancel),
        }
    })
}

fn run_steps<'a>(
    actions: Vec<Step<'a>>,
    cancel: &AtomicBool,
    out: &mut Outcome,
    mut run: impl FnMut(usize, Step<'a>) -> Result<String, String>,
) -> Result<String, String> {
    let mut messages = vec![];
    for (i, step) in actions.into_iter().enumerate() {
        let result = check_stop(cancel).and_then(|()| run(i, step));
        match result {
            Ok(m) => messages.push(m),
            Err(e) => {
                out.status = if cancel.load(Ordering::Relaxed) {
                    "stopped"
                } else {
                    "failed"
                }
                .into();
                return Err(format!("{i} steps completed / 已完成 {i} 步. {e}"));
            }
        }
    }
    Ok(messages.join(" · "))
}

pub fn execute(
    root: &Path,
    plan_id: &str,
    cancel: &AtomicBool,
    progress: impl Fn(&Outcome),
) -> Result<Vec<Outcome>, String> {
    let (volume, _) = smd_platform::fingerprint(root).map_err(msg)?;
    let _lock = store::lock(&volume)?;
    let plan = fetch(root, plan_id)?;
    if plan.preview.items.is_empty() {
        discard(root, plan_id)?;
        return Ok(vec![]);
    }
    check_stop(cancel)?;
    let scan = store::fresh(root, &plan.options, cancel)?;
    if scan.index.volume_id != volume || store::scope(root)? != plan.scope {
        return Err(STALE.into());
    }
    let mut db = store::db()?;
    let tx = db
        .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
        .map_err(msg)?;
    if tx
        .execute(
            "DELETE FROM plans WHERE id=?1 AND scope=?2 AND expires>?3",
            params![plan_id, plan.scope, now()],
        )
        .map_err(msg)?
        != 1
    {
        return Err(STALE.into());
    }
    tx.execute("DELETE FROM snapshots WHERE scope=?1", [&plan.scope])
        .map_err(msg)?;
    tx.commit().map_err(msg)?;
    let mut result = Vec::new();
    for item in &plan.preview.items {
        if cancel.load(Ordering::Acquire) {
            break;
        }
        let action = match item.action {
            Action::Command { .. } => "command",
            Action::Erase { .. } => "erase",
            Action::Compound { .. } => "compound",
            _ => "trash",
        };
        let mut out = Outcome {
            ts: iso_time(now()),
            item_id: item.id.clone(),
            label: item.label.clone(),
            path: item.path.clone(),
            restore: item.restore.clone(),
            status: "interrupted".into(),
            message: "Check before retrying / 请核对操作结果".into(),
            free_before: smd_platform::volume_free(root).map_err(msg)?,
            free_after: 0,
            action: action.into(),
        };
        db.execute(
            "INSERT INTO journal(scope,data) VALUES(?1,?2)",
            params![plan.scope, serde_json::to_string(&out).map_err(msg)?],
        )
        .map_err(msg)?;
        let seq = db.last_insert_rowid();
        out.status = "skipped".into();
        match perform(&scan, item, &plan, cancel, &mut out) {
            Ok(m) => {
                out.status = "done".into();
                out.message = m;
            }
            Err(e) => {
                if cancel.load(Ordering::Relaxed) {
                    out.status = "stopped".into()
                }
                out.message = e;
            }
        }
        match smd_platform::volume_free(root) {
            Ok(free) => out.free_after = free,
            Err(_) => {
                out.free_after = out.free_before;
                out.message.push_str(" · Free space unknown / 可用空间未知");
            }
        }
        if db
            .execute(
                "UPDATE journal SET data=?1 WHERE seq=?2",
                params![serde_json::to_string(&out).map_err(msg)?, seq],
            )
            .map_err(msg)?
            != 1
        {
            return Err("Journal lost / 日志异常".into());
        }
        progress(&out);
        result.push(out);
    }
    Ok(result)
}

#[cfg(test)]
mod tests;
