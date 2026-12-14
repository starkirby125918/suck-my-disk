//! Maintainer-side packaging checks. Neither SHA256SUMS nor a draft is a
//! trust source. The updater still requires a separately signed release.
use super::*;

#[derive(Debug, Serialize)]
pub struct Preflight {
    pub version: String,
    pub portable_sha256: BTreeMap<String, String>,
    pub unsigned_draft_written: bool,
}

/// Inspect the three portable archives for this build. A stable build may
/// additionally prepare an unsigned bundle for independent review/signing.
pub fn preflight(release: &Path, draft: Option<&Path>) -> Result<Preflight, String> {
    prepare(release, draft, env!("CARGO_PKG_VERSION"))
}

// Catch common packaging mistakes such as relabelling a beta as its stable
// version. A version string is only a build hint, never authenticity evidence.
pub(super) fn version_marker(bytes: &[u8], version: &str) -> bool {
    bytes.windows(version.len()).enumerate().any(|(i, word)| {
        word == version.as_bytes()
            && !bytes
                .get(i.wrapping_sub(1))
                .is_some_and(|b| b.is_ascii_digit() || *b == b'.')
            && !bytes
                .get(i + word.len())
                .is_some_and(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+'))
    })
}

pub(super) fn prepare(
    release: &Path,
    draft: Option<&Path>,
    build: &str,
) -> Result<Preflight, String> {
    let version = Version::parse(build).map_err(|_| "Invalid build version")?;
    if draft.is_some() && (!version.pre.is_empty() || !version.build.is_empty()) {
        return Err("Only a stable build may prepare a release draft".into());
    }
    let root = std::path::absolute(release).map_err(io_error)?;
    let source = read(&root.join("SHA256SUMS"), MAX_METADATA)?;
    let deb = build.replacen('-', "~", 1);
    let installers = ["cli", "gui"].map(|kind| {
        [
            format!("smd-{kind}_{deb}_amd64.deb"),
            format!("smd-{kind}-{build}-windows-x64-setup.exe"),
        ]
    });
    // The distribution list may include installers. They are never read,
    // marked checked or added to the update-specific checksum list.
    let hashes = checksum_list(&source, |name| {
        matches!(name, WINDOWS | LINUX | LINUX_GUI)
            || installers.iter().flatten().any(|extra| extra == name)
    })?;
    let mut portable_sha256 = BTreeMap::new();
    let mut files = Files::new();
    let mut assets = Vec::new();
    let mut sums = String::new();
    for name in [LINUX_GUI, LINUX, WINDOWS] {
        let expected = hashes
            .get(name)
            .ok_or_else(|| format!("Missing checksum for {name}"))?;
        let package = read(&root.join(name), MAX_PACKAGE)?;
        let digest = sha256(&package);
        if &digest != expected {
            return Err(format!("Checksum mismatch for {name}"));
        }
        let contents = archive::inspect(name, &package).map_err(|e| format!("{name}: {e}"))?;
        for (file, bytes) in &contents {
            if matches!(file.as_str(), "smd" | "smd-gui" | "smd.exe" | "smd-gui.exe")
                && !version_marker(bytes, build)
            {
                return Err(format!("Missing {build} version marker in {name}/{file}"));
            }
        }
        sums.push_str(&format!("{digest}  {name}\n"));
        portable_sha256.insert(name.into(), digest);
        if draft.is_some() {
            assets.push(Asset {
                name: name.into(),
                bytes: package.len() as u64,
            });
            files.insert(name.into(), package);
        }
    }
    if let Some(destination) = draft {
        let published = time::OffsetDateTime::now_utc().unix_timestamp();
        let manifest = Manifest {
            product: "suck-my-disk".into(),
            version: build.into(),
            channel: "stable".into(),
            published,
            expires: published + 30 * 86400,
            checksums_sha256: sha256(sums.as_bytes()),
            assets,
        };
        files.insert("SHA256SUMS".into(), sums.into_bytes());
        files.insert(
            "release.json".into(),
            serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?,
        );
        stage::publish_files(&root, destination, files)?;
    }
    Ok(Preflight {
        version: build.into(),
        portable_sha256,
        unsigned_draft_written: draft.is_some(),
    })
}
