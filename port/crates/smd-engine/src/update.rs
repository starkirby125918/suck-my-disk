//! The offline verifier is independent of the opt-in signed online updater.
//! A local release directory contains
//! release.json, release.json.sig (hex Ed25519 over the exact JSON bytes),
//! SHA256SUMS and the selected archive. Only a separately trusted public key
//! can authorize a release. Offline staging never executes downloaded files.
use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

mod archive;
mod feed;
mod online;
#[cfg(target_os = "linux")]
mod portable;
mod preflight;
mod recovery;
mod stage;
mod transport;
#[cfg(windows)]
mod windows;
pub use feed::Channel;
pub use online::{
    Installed, Offer, Ready, configured, discover, download, from_directory, install,
    settings_directory, stage_portable,
};
/// Best-effort housekeeping of app-owned update caches. Only a build with an
/// embedded update key participates; failures never block startup.
#[cfg(windows)]
pub fn housekeeping() -> usize {
    if !online::configured() {
        return 0;
    }
    windows::prune_own_cache()
}

#[cfg(not(windows))]
pub fn housekeeping() -> usize {
    0
}

pub use preflight::{Preflight, preflight};
pub use stage::{StagedUpdate, rollback, stage, stage_checked};

const MAX_METADATA: u64 = 64 * 1024;
const MAX_PACKAGE: u64 = 64 << 20;
const MAX_EXPANDED: u64 = 192 << 20;
const WINDOWS: &str = "smd-windows-x64.zip";
const LINUX: &str = "smd-linux-x64.tar.gz";
const LINUX_GUI: &str = "smd-gui-linux-x64.tar.gz";

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Manifest {
    product: String,
    version: String,
    channel: String,
    published: i64,
    expires: i64,
    checksums_sha256: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Asset {
    name: String,
    bytes: u64,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct CheckedUpdate {
    pub version: String,
    pub archive: String,
    pub bytes: u64,
    pub sha256: String,
    pub files: Vec<String>,
    pub expires: i64,
    // Bind the review to *every* signed field, including other platforms.
    // Keep the public report format unchanged.
    #[serde(skip)]
    manifest_sha256: [u8; 32],
}

type Files = BTreeMap<String, Vec<u8>>;

fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

fn version(raw: &str) -> Result<Version, String> {
    let raw = raw.strip_prefix('v').unwrap_or(raw);
    let normalized = match raw.matches('.').count() {
        0 => format!("{raw}.0.0"),
        1 => format!("{raw}.0"),
        _ => raw.to_owned(),
    };
    let parsed = Version::parse(&normalized).map_err(|_| "Invalid release version")?;
    if !parsed.pre.is_empty() || !parsed.build.is_empty() {
        return Err("Only stable versions are supported".into());
    }
    Ok(parsed)
}

fn upgrade_version(proposed: &str, local: &str) -> Result<Version, String> {
    let incoming = version(proposed)?;
    let installed = Version::parse(local).map_err(|_| "Invalid local version")?;
    if incoming <= installed {
        return Err("Release must be newer than the installed version".into());
    }
    Ok(incoming)
}

fn io_error(e: io::Error) -> String {
    e.to_string()
}

/// Refuse symlinks and redirected or changing parents. The validated bytes
/// below are kept in memory for inspection and staging. Never reopen an archive
/// by name after verifying its hash.
fn read(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    let before = smd_platform::fingerprint(path).map_err(io_error)?;
    let metadata = fs::symlink_metadata(path).map_err(io_error)?;
    if !metadata.is_file() || metadata.len() == 0 || metadata.len() > max {
        return Err("Invalid input file type or size".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ,
        };
        options
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_OPEN_NO_RECALL);
    }
    let f = options.open(path).map_err(io_error)?;
    if !f.metadata().map_err(io_error)?.is_file() {
        return Err("Expected a regular file".into());
    }
    let mut out = Vec::new();
    f.take(max + 1).read_to_end(&mut out).map_err(io_error)?;
    if metadata.len() != out.len() as u64
        || smd_platform::fingerprint(path).map_err(io_error)? != before
    {
        return Err("Update input changed during verification".into());
    }
    Ok(out)
}

fn public_key(value: Option<&str>) -> Result<VerifyingKey, String> {
    let encoded = value.ok_or("No trusted release key configured / 未配置受信发布公钥")?;
    let mut raw = [0u8; 32];
    hex::decode_to_slice(encoded, &mut raw).map_err(|_| "Invalid release public key")?;
    let key = VerifyingKey::from_bytes(&raw).map_err(|_| "Invalid release public key")?;
    if key.is_weak() {
        return Err("Weak release public key".into());
    }
    Ok(key)
}

fn signature(bytes: &[u8]) -> Result<Signature, String> {
    let input = std::str::from_utf8(bytes).map_err(|_| "Invalid signature encoding")?;
    let mut raw = [0u8; 64];
    hex::decode_to_slice(input.trim_end_matches(['\r', '\n']), &mut raw)
        .map_err(|_| "Invalid release signature")?;
    Ok(Signature::from_bytes(&raw))
}

fn checksums(bytes: &[u8]) -> Result<BTreeMap<&str, String>, String> {
    checksum_list(bytes, |file| matches!(file, WINDOWS | LINUX | LINUX_GUI))
}

fn checksum_list(
    bytes: &[u8],
    allowed: impl Fn(&str) -> bool,
) -> Result<BTreeMap<&str, String>, String> {
    let mut hashes = BTreeMap::new();
    for line in std::str::from_utf8(bytes)
        .map_err(|_| "Invalid checksum encoding")?
        .lines()
    {
        let (hash, file) = line.split_once(' ').ok_or("Malformed checksum line")?;
        let file = file.trim_start_matches(' ');
        let file = file.strip_prefix('*').unwrap_or(file);
        if hash.len() != 64
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
            || !allowed(file)
            || hashes.insert(file, hash.to_ascii_lowercase()).is_some()
        {
            return Err("Unknown, duplicate or invalid checksum entry".into());
        }
    }
    Ok(hashes)
}

fn platform(gui: bool) -> Result<&'static str, String> {
    match (std::env::consts::OS, std::env::consts::ARCH, gui) {
        ("windows", "x86_64", _) => Ok(WINDOWS),
        ("linux", "x86_64", false) => Ok(LINUX),
        ("linux", "x86_64", true) => Ok(LINUX_GUI),
        _ => Err("No update package for this OS and architecture".into()),
    }
}

fn verify(
    bundle: &Path,
    trusted_key_hex: Option<&str>,
    gui: bool,
) -> Result<(CheckedUpdate, Files), String> {
    let key = public_key(trusted_key_hex)?;
    let archive = platform(gui)?;
    let root = std::path::absolute(bundle).map_err(io_error)?;
    let raw = read(&root.join("release.json"), MAX_METADATA)?;
    let sig = signature(&read(&root.join("release.json.sig"), 130)?)?;
    key.verify_strict(&raw, &sig)
        .map_err(|_| "Invalid Ed25519 release signature")?;
    let manifest: Manifest =
        serde_json::from_slice(&raw).map_err(|_| "Invalid release manifest")?;
    let now = time::OffsetDateTime::now_utc().unix_timestamp();
    if manifest.product != "suck-my-disk"
        || manifest.channel != "stable"
        || manifest.published <= 0
        || manifest.published > now
        || manifest.expires <= now
        || manifest.expires.saturating_sub(manifest.published) > 90 * 86400
    {
        return Err("Release is expired, unpublished or for another product or channel".into());
    }
    let incoming = upgrade_version(&manifest.version, env!("CARGO_PKG_VERSION"))?;
    let sums = read(&root.join("SHA256SUMS"), MAX_METADATA)?;
    if sha256(&sums) != manifest.checksums_sha256.to_ascii_lowercase() {
        return Err("Checksum list does not match the signed manifest".into());
    }
    let mut hashes = checksums(&sums)?;
    let mut selected = None;
    for asset in &manifest.assets {
        let digest = hashes
            .remove(asset.name.as_str())
            .ok_or("Missing or duplicate asset checksum")?;
        if asset.bytes == 0 || asset.bytes > MAX_PACKAGE {
            return Err("Invalid package size".into());
        }
        if asset.name == archive {
            selected = Some((asset.bytes, digest));
        }
    }
    if !hashes.is_empty() {
        return Err("Checksum list contains an undeclared package".into());
    }
    let (size, hash) = selected.ok_or("No signed package for the selected platform")?;
    let bytes = read(&root.join(archive), size)?;
    if bytes.len() as u64 != size || sha256(&bytes) != hash {
        return Err("Package failed SHA-256 verification".into());
    }
    let files = archive::inspect(archive, &bytes)?;
    let checked = CheckedUpdate {
        version: incoming.to_string(),
        archive: archive.to_owned(),
        bytes: size,
        sha256: hash,
        files: files.keys().cloned().collect(),
        expires: manifest.expires,
        manifest_sha256: Sha256::digest(&raw).into(),
    };
    Ok((checked, files))
}

/// Verify the platform-specific archive without writing to disk.
pub fn check(
    bundle: &Path,
    trusted_key_hex: Option<&str>,
    gui: bool,
) -> Result<CheckedUpdate, String> {
    verify(bundle, trusted_key_hex, gui).map(|(checked, _)| checked)
}

#[cfg(test)]
mod tests;
