//! Durable, one-shot file recovery. Neither CLI nor WebView supplies a
//! destination path. Only the platform may resolve a Trash entry.
use crate::{
    Outcome, Recovery, RestorePlan, guard, iso_time,
    store::{self, digest, msg, now},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use smd_platform::RecycleReceipt;
use smd_platform::RestoreStatus;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use uuid::Uuid;

const STALE: &str = "Recovery no longer matches. Check the Trash. / 还原记录已失效，请检查回收站";
const EXPIRED: &str = "Review the restore again / 请重新预览还原目标";

fn receipt_id(scope: &str, seq: i64, raw: &str) -> String {
    digest(format!("recycle-v1/{scope}/{seq}/{raw}"))
}

/// Persist each completed move before the next step. An interrupted batch
/// must not lose the successful steps' original locations.
pub(crate) fn record(
    db: &mut Connection,
    scope: &str,
    seq: i64,
    receipt: RecycleReceipt,
) -> Result<Recovery, String> {
    let raw = serde_json::to_string(&receipt).map_err(msg)?;
    let entry = Recovery {
        id: receipt_id(scope, seq, &raw),
        path: receipt.original.to_str().ok_or(STALE)?.to_owned(),
        restored: false,
    };
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(msg)?;
    let mut outcome = read_outcome(&tx, scope, seq)?;
    outcome.recoveries.push(entry.clone());
    tx.execute(
        "INSERT INTO recoveries(id,scope,seq,receipt) VALUES(?1,?2,?3,?4)",
        params![entry.id, scope, seq, raw],
    )
    .map_err(msg)?;
    save_outcome(&tx, scope, seq, &outcome)?;
    tx.commit().map_err(msg)?;
    Ok(entry)
}

fn read_outcome(db: &Connection, scope: &str, seq: i64) -> Result<Outcome, String> {
    let raw: String = db
        .query_row(
            "SELECT data FROM journal WHERE scope=?1 AND seq=?2",
            params![scope, seq],
            |r| r.get(0),
        )
        .optional()
        .map_err(msg)?
        .ok_or(STALE)?;
    serde_json::from_str(&raw).map_err(msg)
}

fn save_outcome(db: &Connection, scope: &str, seq: i64, out: &Outcome) -> Result<(), String> {
    let n = db
        .execute(
            "UPDATE journal SET data=?1 WHERE scope=?2 AND seq=?3",
            params![serde_json::to_string(out).map_err(msg)?, scope, seq],
        )
        .map_err(msg)?;
    if n != 1 {
        return Err(STALE.into());
    }
    Ok(())
}

struct Verified {
    seq: i64,
    outcome: Outcome,
    entry: Recovery,
    receipt: RecycleReceipt,
}

fn read(db: &Connection, root: &Path, scope: &str, id: &str) -> Result<Verified, String> {
    let (seq, raw): (i64, String) = db
        .query_row(
            "SELECT seq,receipt FROM recoveries WHERE scope=?1 AND id=?2 AND restored=0",
            params![scope, id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(msg)?
        .ok_or(STALE)?;
    if receipt_id(scope, seq, &raw) != id {
        return Err(STALE.into());
    }
    let receipt: RecycleReceipt = serde_json::from_str(&raw).map_err(msg)?;
    let path = &receipt.original;
    if path == root || !path.starts_with(root) || guard::denied(path) || guard::git_tracked(path) {
        return Err(STALE.into());
    }
    let outcome = read_outcome(db, scope, seq)?;
    let entry = outcome
        .recoveries
        .iter()
        .find(|e| !e.restored && e.id == id && path == Path::new(&e.path))
        .cloned()
        .ok_or(STALE)?;
    Ok(Verified {
        seq,
        outcome,
        entry,
        receipt,
    })
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    nonce: String,
    recovery_id: String,
    scope: String,
    issued: i64,
}

fn restore_error(error: std::io::Error) -> String {
    match error.kind() {
        std::io::ErrorKind::AlreadyExists => {
            "Destination already exists / 原位置已有同名文件，未覆盖".into()
        }
        _ => format!("{STALE} ({error})"),
    }
}

pub fn preview_restore(root: &Path, id: &str) -> Result<RestorePlan, String> {
    preview_restore_with_cancel(root, id, &AtomicBool::new(false))
}

fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Cancelled / 已取消".into())
    } else {
        Ok(())
    }
}

pub fn preview_restore_with_cancel(
    root: &Path,
    id: &str,
    cancel: &AtomicBool,
) -> Result<RestorePlan, String> {
    check_cancel(cancel)?;
    let root = std::path::absolute(root).map_err(msg)?;
    let _lock = store::lock(&smd_platform::fingerprint(&root).map_err(msg)?.0)?;
    let db = store::db()?;
    let scope = store::scope(&root)?;
    let verified = read(&db, &root, &scope, id)?;
    smd_platform::validate_restore_with_cancel(&root, &verified.receipt, cancel)
        .map_err(restore_error)?;
    check_cancel(cancel)?;
    let issued = now();
    let expires = issued + 600;
    let body = serde_json::to_string(&Ticket {
        nonce: Uuid::new_v4().to_string(),
        recovery_id: id.to_owned(),
        scope: scope.clone(),
        issued,
    })
    .map_err(msg)?;
    let plan_id = digest(&body);
    db.execute(
        "INSERT INTO plans VALUES(?1,?2,?3,?4)",
        params![plan_id, scope, expires, body],
    )
    .map_err(msg)?;
    Ok(RestorePlan {
        plan_id,
        expires_at: iso_time(expires),
        recovery: verified.entry,
    })
}

pub fn restore(root: &Path, id: &str, plan_id: &str) -> Result<Outcome, String> {
    restore_with_cancel(root, id, plan_id, &AtomicBool::new(false))
}

pub fn restore_with_cancel(
    root: &Path,
    id: &str,
    plan_id: &str,
    cancel: &AtomicBool,
) -> Result<Outcome, String> {
    check_cancel(cancel)?;
    let root = std::path::absolute(root).map_err(msg)?;
    let _lock = store::lock(&smd_platform::fingerprint(&root).map_err(msg)?.0)?;
    let scope = store::scope(&root)?;
    let mut db = store::db()?;
    let free_before = smd_platform::volume_free(&root).map_err(msg)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(msg)?;
    let raw: String = tx
        .query_row(
            "SELECT body FROM plans WHERE id=?1 AND scope=?2 AND expires>?3",
            params![plan_id, scope, now()],
            |r| r.get(0),
        )
        .optional()
        .map_err(msg)?
        .ok_or(EXPIRED)?;
    if digest(&raw) != plan_id {
        return Err(EXPIRED.into());
    }
    let ticket: Ticket = serde_json::from_str(&raw).map_err(|_| EXPIRED)?;
    if ticket.scope != scope
        || ticket.recovery_id != id
        || !(0..600).contains(&now().saturating_sub(ticket.issued))
    {
        return Err(EXPIRED.into());
    }
    let mut verified = read(&tx, &root, &scope, id)?;
    let mut out = Outcome {
        ts: iso_time(now()),
        item_id: verified.outcome.item_id.clone(),
        label: verified.outcome.label.clone(),
        status: "interrupted".into(),
        message: "Check the destination before retrying / 请核对原位置后再试".into(),
        path: Some(verified.entry.path.clone()),
        restore: None,
        free_before,
        free_after: free_before,
        action: "restore".into(),
        recoveries: vec![],
    };
    tx.execute(
        "DELETE FROM plans WHERE id=?1 AND scope=?2",
        params![plan_id, scope],
    )
    .map_err(msg)?;
    tx.execute("DELETE FROM snapshots WHERE scope=?1", [&scope])
        .map_err(msg)?;
    tx.execute(
        "INSERT INTO journal(scope,data) VALUES(?1,?2)",
        params![scope, serde_json::to_string(&out).map_err(msg)?],
    )
    .map_err(msg)?;
    let seq = tx.last_insert_rowid();
    tx.commit().map_err(msg)?;

    // The OS move is no-replace and repeats all identity checks. Never
    // retry automatically if the process dies between rename and commit.
    let attempt = if store::scope(&root)? != scope || guard::git_tracked(&verified.receipt.original)
    {
        Err(STALE.into())
    } else {
        smd_platform::restore_with_cancel(&root, &verified.receipt, cancel).map_err(restore_error)
    };
    out.free_after = smd_platform::volume_free(&root).unwrap_or(free_before);
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(msg)?;
    if let Err(error) = &attempt {
        out.status = if cancel.load(Ordering::Acquire) {
            "stopped"
        } else {
            "failed"
        }
        .into();
        out.message = error.clone();
    } else {
        if let Ok(RestoreStatus::NeedsReview(details)) = &attempt {
            out.status = "review".into();
            out.message = format!(
                "Moved. Verify the destination before further changes. / 已移动，请人工核对原位置，勿重试。 {details}"
            );
        } else {
            out.status = "done".into();
            out.message = "Restored to the original location / 已还原到原位置".into();
        }
        for e in &mut verified.outcome.recoveries {
            if e.id == id {
                e.restored = true;
            }
        }
        save_outcome(&tx, &scope, verified.seq, &verified.outcome)?;
        if tx
            .execute(
                "UPDATE recoveries SET restored=1 WHERE id=?1 AND scope=?2 AND restored=0",
                params![id, scope],
            )
            .map_err(msg)?
            != 1
        {
            return Err(STALE.into());
        }
    }
    save_outcome(&tx, &scope, seq, &out)?;
    tx.commit().map_err(msg)?;
    attempt.map(|_| out)
}
