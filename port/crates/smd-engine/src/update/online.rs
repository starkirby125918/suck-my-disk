use super::{
    Files, LINUX, LINUX_GUI, MAX_METADATA, WINDOWS, archive,
    feed::{self, Channel, Entry, Release},
    io_error, platform, public_key, read, sha256, stage,
    transport::{Fetch, Http, active},
};
use ed25519_dalek::VerifyingKey;
use serde::Serialize;
use std::{
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
};

const KEY: Option<&str> = option_env!("SMD_UPDATE_PUBLIC_KEY");
const CHANGED: &str = "Update changed. Check again / 更新内容或安装状态变化，请重新检查";
const SYSTEM: &str = "Use your trusted APT source / 请使用受信的 APT 软件源更新";

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub version: String,
    pub channel: Channel,
    pub notes: String,
    pub bytes: u64,
    pub method: String,
    pub expires: i64,
    pub sync_cli: bool,
    #[serde(skip)]
    proof: Proof,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Proof {
    raw: Vec<u8>,
    sig: Vec<u8>,
    requested: Channel,
    gui: bool,
    source: Option<PathBuf>,
    stage_only: bool,
    assets: Vec<Entry>,
}

pub struct Ready {
    pub offer: Offer,
    data: Files,
}

impl std::fmt::Debug for Ready {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Ready")
            .field("version", &self.offer.version)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Serialize)]
pub struct Installed {
    pub version: String,
    pub pending: bool,
    pub backup: Option<PathBuf>,
}

pub fn configured() -> bool {
    public_key(KEY).is_ok()
}
pub fn settings_directory() -> Result<PathBuf, String> {
    crate::store::state()
}

fn selection(
    version: &str,
    gui: bool,
    sync_cli: bool,
    stage_only: bool,
) -> Result<(&'static str, Vec<String>), String> {
    let archive = platform(gui)?;
    if stage_only {
        return Ok(("stage", vec![archive.into()]));
    }
    #[cfg(windows)]
    {
        let Some(kinds) = super::windows::components(gui, sync_cli)? else {
            return Ok(("windows-portable", vec![WINDOWS.into()]));
        };
        let assets = kinds
            .iter()
            .map(|kind| format!("smd-{kind}-{version}-windows-x64-setup.exe"))
            .collect();
        Ok(("windows-installer", assets))
    }
    #[cfg(target_os = "linux")]
    {
        let _ = sync_cli;
        let exe = std::env::current_exe().map_err(io_error)?;
        if exe.starts_with("/usr/bin") || exe.starts_with("/bin") {
            let kind = if gui { "gui" } else { "cli" };
            let deb = version.replacen('-', "~", 1);
            return Ok(("apt", vec![format!("smd-{kind}_{deb}_amd64.deb")]));
        }
        Ok(("portable", vec![archive.into()]))
    }
}

fn offer(release: Release, mut proof: Proof, sync_cli: bool) -> Result<Offer, String> {
    let (method, names) = selection(&release.version, proof.gui, sync_cli, proof.stage_only)?;
    proof.assets = names
        .iter()
        .map(|name| {
            release
                .assets
                .iter()
                .find(|a| a.name == *name)
                .cloned()
                .ok_or(CHANGED)
        })
        .collect::<Result<_, _>>()?;
    Ok(Offer {
        version: release.version,
        channel: release.channel,
        notes: release.notes,
        bytes: proof.assets.iter().map(|a| a.bytes).sum(),
        method: method.into(),
        expires: release.expires,
        sync_cli: proof.gui && method == "windows-installer" && proof.assets.len() > 1,
        proof,
    })
}

fn validate(item: &Offer, key: &VerifyingKey) -> Result<(), String> {
    let p = &item.proof;
    let again = feed::verify(&p.raw, &p.sig, key, p.requested, crate::store::now())?;
    if offer(again, p.clone(), item.sync_cli)? != *item {
        return Err(CHANGED.into());
    }
    Ok(())
}

fn query(
    remote: &dyn Fetch,
    key: &VerifyingKey,
    channel: Channel,
    gui: bool,
    sync_cli: bool,
    cancel: &AtomicBool,
) -> Result<Option<Offer>, String> {
    let Some(version) = feed::latest(remote, channel, cancel)? else {
        return Ok(None);
    };
    let raw = remote.get(&feed::url(&version, feed::MANIFEST), MAX_METADATA, cancel)?;
    let sig = remote.get(&feed::url(&version, feed::SIGNATURE), 130, cancel)?;
    let release = feed::verify(&raw, &sig, key, channel, crate::store::now())?;
    if release.version != version {
        return Err(CHANGED.into());
    }
    let proof = Proof {
        raw,
        sig,
        requested: channel,
        gui,
        source: None,
        stage_only: false,
        assets: vec![],
    };
    offer(release, proof, sync_cli).map(Some)
}

pub fn discover(
    channel: Channel,
    gui: bool,
    sync_cli: bool,
    cancel: &AtomicBool,
) -> Result<Option<Offer>, String> {
    active(cancel)?;
    let key = public_key(KEY)?;
    query(&Http::new()?, &key, channel, gui, sync_cli, cancel)
}

/// Read a mirror of the signed online feed from removable media or a local
/// directory. Verification never accepts a public key from that directory.
pub fn from_directory(dir: &Path, channel: Channel, gui: bool) -> Result<Offer, String> {
    let key = public_key(KEY)?;
    let source = std::path::absolute(dir).map_err(io_error)?;
    let raw = read(&source.join(feed::MANIFEST), MAX_METADATA)?;
    let sig = read(&source.join(feed::SIGNATURE), 130)?;
    let release = feed::verify(&raw, &sig, &key, channel, crate::store::now())?;
    let proof = Proof {
        raw,
        sig,
        requested: channel,
        gui,
        source: Some(source),
        stage_only: false,
        assets: vec![],
    };
    offer(release, proof, false)
}

fn check_files(item: &Offer, data: &Files) -> Result<(), String> {
    if data.len() != item.proof.assets.len() {
        return Err(CHANGED.into());
    }
    for entry in &item.proof.assets {
        let bytes = data.get(&entry.name).ok_or(CHANGED)?;
        if bytes.len() as u64 != entry.bytes || sha256(bytes) != entry.sha256 {
            return Err("Package failed SHA-256 verification / 更新包大小或校验值不匹配".into());
        }
        match entry.name.as_str() {
            WINDOWS | LINUX | LINUX_GUI => {
                archive::inspect(&entry.name, bytes)?;
            }
            #[cfg(windows)]
            _ if item.method == "windows-installer"
                && super::windows::valid_package(&entry.name, &item.version, bytes) => {}
            _ => return Err(CHANGED.into()),
        }
    }
    Ok(())
}

fn fetch(
    item: &Offer,
    key: &VerifyingKey,
    remote: Option<&dyn Fetch>,
    cancel: &AtomicBool,
) -> Result<Ready, String> {
    active(cancel)?;
    validate(item, key)?;
    match item.method.as_str() {
        "apt" => return Err(SYSTEM.into()),
        "windows-portable" => {
            return Err(
                "Extract the update with smd update --stage / 请使用命令行暂存 Windows 便携版"
                    .into(),
            );
        }
        "portable" | "windows-installer" | "stage" => {}
        _ => return Err(CHANGED.into()),
    }
    let mut data = Files::new();
    for entry in &item.proof.assets {
        active(cancel)?;
        let bytes = match &item.proof.source {
            Some(root) => read(&root.join(&entry.name), entry.bytes)?,
            None => remote.ok_or(CHANGED)?.get(
                &feed::url(&item.version, &entry.name),
                entry.bytes,
                cancel,
            )?,
        };
        data.insert(entry.name.clone(), bytes);
    }
    active(cancel)?;
    check_files(item, &data)?;
    Ok(Ready {
        offer: item.clone(),
        data,
    })
}

pub fn download(item: &Offer, cancel: &AtomicBool) -> Result<Ready, String> {
    let key = public_key(KEY)?;
    if item.proof.source.is_some() {
        fetch(item, &key, None, cancel)
    } else {
        fetch(item, &key, Some(&Http::new()?), cancel)
    }
}

pub fn stage_portable(
    item: &Offer,
    destination: &Path,
    cancel: &AtomicBool,
) -> Result<PathBuf, String> {
    let key = public_key(KEY)?;
    validate(item, &key)?;
    let mut proof = item.proof.clone();
    proof.stage_only = true;
    let doc = feed::verify(
        &proof.raw,
        &proof.sig,
        &key,
        proof.requested,
        crate::store::now(),
    )?;
    let staged = download(&offer(doc, proof, false)?, cancel)?;
    let name = platform(item.proof.gui)?;
    let files = archive::inspect(name, staged.data.get(name).ok_or(CHANGED)?)?;
    let source = match &item.proof.source {
        Some(dir) => dir.clone(),
        None => settings_directory()?,
    };
    active(cancel)?;
    stage::publish_files(&source, destination, files)?;
    std::path::absolute(destination).map_err(io_error)
}

pub fn install(ready: &Ready, cancel: &AtomicBool) -> Result<Installed, String> {
    active(cancel)?;
    let key = public_key(KEY)?;
    let item = &ready.offer;
    validate(item, &key)?;
    check_files(item, &ready.data)?;
    if !matches!(item.method.as_str(), "windows-installer" | "portable") {
        return Err(CHANGED.into());
    }
    let _lock = crate::store::lock("smd-software-update")?;
    let backup = super::recovery::backup(&item.version, cancel)?;
    active(cancel)?;
    validate(item, &key)?;
    #[cfg(windows)]
    super::windows::launch(&item.version, item.proof.gui, item.sync_cli, &ready.data)?;
    #[cfg(target_os = "linux")]
    {
        let name = platform(item.proof.gui)?;
        let files = archive::inspect(name, ready.data.get(name).ok_or(CHANGED)?)?;
        let program = if item.proof.gui { "smd-gui" } else { "smd" };
        let new = files.get(program).ok_or(CHANGED)?;
        let signer = KEY.ok_or(CHANGED)?.as_bytes();
        // Signatures authenticate bytes, but a mislabelled or keyless build
        // would strand a portable client on the wrong update channel.
        if !super::preflight::version_marker(new, &item.version)
            || !new.windows(signer.len()).any(|s| s == signer)
        {
            return Err(
                "Unexpected portable build or signing identity / 便携版版本或签名身份不一致".into(),
            );
        }
        super::portable::apply(program, new, cancel)?;
    }
    Ok(Installed {
        version: item.version.clone(),
        pending: cfg!(windows),
        backup,
    })
}
