//! Signed feed v2. Release listings are only hints. The signed raw document
//! authorizes exact bytes, never a URL, install directory or command.
use super::transport::{Fetch, REPO, active};
use super::{LINUX, LINUX_GUI, MAX_METADATA, MAX_PACKAGE, WINDOWS, signature};
use ed25519_dalek::VerifyingKey;
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, sync::atomic::AtomicBool};

pub(super) const MANIFEST: &str = "smd-update.json";
pub(super) const SIGNATURE: &str = "smd-update.json.sig";
const INVALID: &str = "Invalid update manifest / 更新清单无效";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Stable,
    Beta,
}

impl Channel {
    pub fn current() -> Self {
        if env!("CARGO_PKG_VERSION").contains("-beta.") {
            Self::Beta
        } else {
            Self::Stable
        }
    }
    fn accepts(self, other: Self) -> bool {
        self == Self::Beta || other == Self::Stable
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Entry {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Release {
    pub schema: u8,
    pub product: String,
    pub channel: Channel,
    pub version: String,
    pub published: i64,
    pub expires: i64,
    pub notes: String,
    pub assets: Vec<Entry>,
}

fn parse(raw: &str) -> Option<(Version, Channel)> {
    let v = Version::parse(raw).ok()?;
    if !v.build.is_empty() || v.to_string() != raw {
        return None;
    }
    let channel = if v.pre.is_empty() {
        Channel::Stable
    } else {
        let rev = v.pre.as_str().strip_prefix("beta.")?;
        if !rev.bytes().all(|b| b.is_ascii_digit()) || rev.is_empty() {
            return None;
        }
        Channel::Beta
    };
    Some((v, channel))
}

pub(super) fn names(version: &str) -> BTreeSet<String> {
    let deb = version.replacen('-', "~", 1);
    let mut names = BTreeSet::from([WINDOWS.into(), LINUX.into(), LINUX_GUI.into()]);
    for k in ["cli", "gui"] {
        names.insert(format!("smd-{k}_{deb}_amd64.deb"));
        names.insert(format!("smd-{k}-{version}-windows-x64-setup.exe"));
    }
    names
}

pub(super) fn verify(
    raw: &[u8],
    sig: &[u8],
    key: &VerifyingKey,
    channel: Channel,
    now: i64,
) -> Result<Release, String> {
    if raw.len() > MAX_METADATA as usize || sig.len() > 130 {
        return Err(INVALID.into());
    }
    key.verify_strict(raw, &signature(sig)?)
        .map_err(|_| "Bad release signature / 更新签名无效")?;
    let release: Release = serde_json::from_slice(raw).map_err(|_| INVALID)?;
    let (version, kind) = parse(&release.version).ok_or(INVALID)?;
    if release.schema != 2
        || release.product != "suck-my-disk"
        || release.channel != kind
        || !channel.accepts(kind)
        || release.notes.len() > 8192
        || release
            .notes
            .chars()
            .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(INVALID.into());
    }
    if version <= Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| INVALID)? {
        return Err("Refusing a downgrade or reinstall / 拒绝降级或覆盖相同版本".into());
    }
    if release.published <= 0
        || release.published > now
        || release.expires <= now
        || release.expires.saturating_sub(release.published) > 90 * 86400
    {
        return Err("Update metadata expired or not yet valid / 更新清单已过期或尚未生效".into());
    }
    let mut expected = names(&release.version);
    for a in &release.assets {
        if !expected.remove(&a.name)
            || !(1..=MAX_PACKAGE).contains(&a.bytes)
            || a.sha256.len() != 64
            || !a
                .sha256
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            return Err(INVALID.into());
        }
    }
    if !expected.is_empty() {
        return Err(INVALID.into());
    }
    Ok(release)
}

#[derive(Deserialize)]
struct Tag {
    draft: bool,
    prerelease: bool,
    tag_name: String,
}

// Never accept html_url, browser_download_url or an arbitrary "next" URL
// from the list. Bound pagination even when other release channels coexist.
pub(super) fn latest(
    src: &dyn Fetch,
    channel: Channel,
    cancel: &AtomicBool,
) -> Result<Option<String>, String> {
    let mut best = Version::parse(env!("CARGO_PKG_VERSION")).map_err(|_| INVALID)?;
    let mut found = false;
    for page in 1..=5 {
        active(cancel)?;
        let url = format!("https://api.github.com/repos/{REPO}/releases?per_page=30&page={page}");
        let raw = src.get(&url, 4 << 20, cancel)?;
        let list: Vec<Tag> = serde_json::from_slice(&raw)
            .map_err(|_| "Invalid GitHub release list / 发布列表无效")?;
        for item in &list {
            if item.draft {
                continue;
            }
            let Some((v, c)) = item.tag_name.strip_prefix("port-v").and_then(parse) else {
                continue;
            };
            if item.prerelease == (c == Channel::Beta) && channel.accepts(c) && v > best {
                best = v;
                found = true;
            }
        }
        if list.len() < 30 {
            return Ok(found.then(|| best.to_string()));
        }
    }
    if found {
        Ok(Some(best.to_string()))
    } else {
        Err("No matching version in the first 150 releases / 前 150 条发布中没有匹配版本".into())
    }
}

pub(super) fn url(version: &str, name: &str) -> String {
    format!("https://github.com/{REPO}/releases/download/port-v{version}/{name}")
}
