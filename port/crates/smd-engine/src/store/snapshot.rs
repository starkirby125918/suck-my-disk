//! Versioned native paths and fixed-width little-endian metadata. Only the
//! tail after the previous path's common byte prefix is stored. A record may
//! span parts, including in the middle of a Windows UTF-16 code unit.
use super::*;
use rusqlite::Transaction;
use std::io::{self, Read, Write};

#[derive(Serialize, Deserialize)]
struct Header {
    version: String,
    summary: Summary,
    total: u64,
    free: u64,
    volume: String,
    report: Option<(Options, String)>,
    payload: parts::Payload,
}

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

#[cfg(unix)]
fn encode(path: &Path, raw: &mut Vec<u8>) {
    use std::os::unix::ffi::OsStrExt;
    raw.extend_from_slice(path.as_os_str().as_bytes());
}

#[cfg(windows)]
fn encode(path: &Path, raw: &mut Vec<u8>) {
    use std::os::windows::ffi::OsStrExt;
    raw.extend(path.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
}

#[cfg(unix)]
fn decode(raw: &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    if raw.contains(&0) {
        return Err(invalid());
    }
    Ok(std::ffi::OsStr::from_bytes(raw).into())
}

#[cfg(windows)]
fn decode(raw: &[u8]) -> io::Result<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    let (pairs, rest) = raw.as_chunks::<2>();
    if !rest.is_empty() {
        return Err(invalid());
    }
    let words = pairs
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect::<Vec<_>>();
    if words.contains(&0) {
        return Err(invalid());
    }
    Ok(std::ffi::OsString::from_wide(&words).into())
}

fn encode_nodes(out: &mut dyn Write, index: &Index) -> io::Result<()> {
    let mut previous = Vec::new();
    let mut path = Vec::new();
    for n in &index.entries {
        path.clear();
        encode(
            n.path.strip_prefix(&index.root).map_err(|_| invalid())?,
            &mut path,
        );
        let shared = previous
            .iter()
            .zip(&path)
            .take_while(|(a, b)| a == b)
            .count();
        for len in [shared, path.len() - shared] {
            out.write_all(&u32::try_from(len).map_err(|_| invalid())?.to_le_bytes())?;
        }
        out.write_all(&path[shared..])?;
        out.write_all(&[u8::from(n.is_dir) | (u8::from(n.incomplete) << 1)])?;
        out.write_all(&n.bytes.to_le_bytes())?;
        out.write_all(&n.logical.to_le_bytes())?;
        out.write_all(&n.modified.to_le_bytes())?;
        out.write_all(&n.id.to_le_bytes())?;
        out.write_all(&n.links.to_le_bytes())?;
        std::mem::swap(&mut previous, &mut path);
    }
    Ok(())
}

fn bytes<const N: usize>(input: &mut dyn Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    input.read_exact(&mut b)?;
    Ok(b)
}

fn decode_nodes(input: &mut dyn Read, root: &Path, summary: Summary) -> io::Result<Vec<Node>> {
    let count = summary
        .files
        .checked_add(summary.directories)
        .ok_or_else(invalid)?;
    // Avoid allocating based on an untrusted header or path length alone.
    let mut entries = Vec::<Node>::with_capacity(count.min(65_536) as usize);
    let mut raw = Vec::new();
    for _ in 0..count {
        let shared = u32::from_le_bytes(bytes(input)?) as usize;
        let suffix = u32::from_le_bytes(bytes(input)?) as usize;
        if shared > raw.len() || suffix == 0 {
            return Err(invalid());
        }
        raw.truncate(shared);
        if input.take(suffix as u64).read_to_end(&mut raw)? != suffix {
            return Err(invalid());
        }
        let rel = decode(&raw)?;
        if rel.as_os_str().is_empty()
            || rel
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_)))
        {
            return Err(invalid());
        }
        let path = root.join(rel);
        let flags = bytes::<1>(input)?[0];
        if flags > 3 || entries.last().is_some_and(|n| n.path >= path) {
            return Err(invalid());
        }
        entries.push(Node {
            path,
            is_dir: flags & 1 != 0,
            incomplete: flags & 2 != 0,
            bytes: u64::from_le_bytes(bytes(input)?),
            logical: u64::from_le_bytes(bytes(input)?),
            modified: i64::from_le_bytes(bytes(input)?),
            id: u128::from_le_bytes(bytes(input)?),
            links: u64::from_le_bytes(bytes(input)?),
        });
    }
    Ok(entries)
}

pub(super) fn save(
    tx: &Transaction<'_>,
    key: &str,
    index: &Index,
    report: Option<(&Report, Options, &str)>,
    cancel: &AtomicBool,
) -> Result<(), String> {
    let payload = parts::store(tx, key, "", cancel, |out| {
        encode_nodes(out, index)?;
        if let Some((report, _, _)) = report {
            serde_json::to_writer(out, report)?;
        }
        Ok(())
    })?;
    let header = Header {
        version: env!("CARGO_PKG_VERSION").into(),
        summary: index.summary,
        total: index.volume_total,
        free: index.volume_free,
        volume: index.volume_id.clone(),
        report: report.map(|(_, o, id)| (o, id.to_owned())),
        payload,
    };
    let data = serde_json::to_vec(&header).map_err(msg)?;
    tx.execute(
        "INSERT OR REPLACE INTO snapshots VALUES(?1,?2,?3,?4)",
        params![key, now(), digest(&data), data],
    )
    .map_err(msg)?;
    Ok(())
}

fn header(tx: &Transaction<'_>, root: &Path, key: &str) -> Result<Option<Header>, String> {
    // Never fetch a giant v1/v2 blob just to learn that it is obsolete.
    let row: Option<(i64, String, Vec<u8>)> = tx
        .query_row(
            "SELECT stamp,checksum,data FROM snapshots WHERE scope=?1 AND length(data)<=16384",
            [key],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(msg)?;
    let Some((stamp, hash, data)) = row else {
        return Ok(None);
    };
    if !(0..3600).contains(&now().saturating_sub(stamp)) || digest(&data) != hash {
        return Ok(None);
    }
    let Ok(cache) = serde_json::from_slice::<Header>(&data) else {
        return Ok(None);
    };
    if cache.version != env!("CARGO_PKG_VERSION")
        || cache.volume != smd_platform::fingerprint(root).map_err(msg)?.0
    {
        return Ok(None);
    }
    Ok(Some(cache))
}

pub(super) fn cached(root: &Path) -> Result<Option<Stored>, String> {
    let key = scope(root)?;
    let root = std::path::absolute(root).map_err(msg)?;
    let mut conn = db()?;
    read(&mut conn, &key, root)
}

fn read(conn: &mut Connection, key: &str, root: PathBuf) -> Result<Option<Stored>, String> {
    let tx = conn.transaction().map_err(msg)?;
    let Some(cache) = header(&tx, &root, key)? else {
        return Ok(None);
    };
    // Verify the complete stream before publishing any part of the index.
    Ok(cache
        .payload
        .load(&tx, key, "", |input| {
            let entries = decode_nodes(input, &root, cache.summary)?;
            let report = match cache.report {
                Some((o, id)) => Some((serde_json::from_reader(input)?, o, id)),
                None => None,
            };
            Ok((
                Index {
                    root,
                    summary: cache.summary,
                    entries,
                    volume_total: cache.total,
                    volume_free: cache.free,
                    volume_id: cache.volume,
                },
                report,
            ))
        })
        .ok())
}

// The caller already owns the in-memory tree. Verify the stored generation
// and every byte without allocating another full tree or trusting a header alone.
pub(crate) fn matches_generation(
    root: &Path,
    options: &Options,
    generation: &str,
) -> Result<bool, String> {
    let key = scope(root)?;
    let mut conn = db()?;
    let tx = conn.transaction().map_err(msg)?;
    let Some(cache) = header(&tx, root, &key)? else {
        return Ok(false);
    };
    let Some((saved, id)) = cache.report else {
        return Ok(false);
    };
    if id != generation
        || saved.days != options.days
        || saved.zh != options.zh
        || saved.external != options.external
    {
        return Ok(false);
    }
    Ok(cache
        .payload
        .load(&tx, &key, "", |input| io::copy(input, &mut io::sink()))
        .is_ok())
}

#[cfg(test)]
mod tests;
