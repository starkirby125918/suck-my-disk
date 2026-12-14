//! All release keys are freshly generated in memory for each fixture. No
//! installer, staged executable, signing service or network request is used.
use super::*;
use ed25519_dalek::{Signer, SigningKey};
use flate2::{Compression, write::GzEncoder};
use std::io::{Cursor, Write};
use tempfile::TempDir;

pub(super) fn random_key() -> SigningKey {
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).unwrap();
    let key = SigningKey::from_bytes(&seed);
    seed.fill(0);
    key
}

// Minimal headers for the architecture checks. Never executable test code.
fn pe(name: &str) -> Vec<u8> {
    let mut data = vec![0; 368];
    data[..2].copy_from_slice(b"MZ");
    data[60..64].copy_from_slice(&64u32.to_le_bytes());
    data[64..70].copy_from_slice(b"PE\0\0\x64\x86");
    data[70] = 1;
    data[84] = 240;
    data[86] = 2;
    data[88..90].copy_from_slice(&0x20bu16.to_le_bytes());
    data[104] = 1;
    data[156] = if name == "smd-gui.exe" { 2 } else { 3 };
    data.extend_from_slice(b"9.8.7");
    data
}

fn elf() -> Vec<u8> {
    let mut data = vec![0; 120];
    data[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    data[16] = 3;
    data[18] = 0x3e;
    data[20] = 1;
    data[24] = 1;
    data[32] = 64;
    data[52] = 64;
    data[54] = 56;
    data[56] = 1;
    data.extend_from_slice(b"9.8.7");
    data
}

pub(super) fn zip_files(names: &[&str]) -> Vec<u8> {
    zip_data(names, pe)
}

fn zip_data(names: &[&str], data: impl Fn(&str) -> Vec<u8>) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    for name in names {
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        writer.start_file(*name, options).unwrap();
        writer.write_all(&data(name)).unwrap();
    }
    writer.finish().unwrap().into_inner()
}

pub(super) fn tar_files(names: &[&str], link: bool) -> Vec<u8> {
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    for name in names {
        let mut hdr = tar::Header::new_gnu();
        hdr.set_mode(0o755);
        hdr.set_path(name).unwrap();
        let data = if link {
            hdr.set_entry_type(tar::EntryType::Symlink);
            hdr.set_link_name("../original").unwrap();
            vec![]
        } else {
            elf()
        };
        hdr.set_size(data.len() as u64);
        hdr.set_cksum();
        tar.append(&hdr, data.as_slice()).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap()
}

struct Fixture {
    home: TempDir,
    bundle: PathBuf,
    key: SigningKey,
    public: String,
    manifest: Manifest,
}

impl Fixture {
    fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let bundle = home.path().join("bundle");
        fs::create_dir(&bundle).unwrap();
        let key = random_key();
        let public = hex::encode(key.verifying_key().as_bytes());
        let mut sums = String::new();
        let mut assets = vec![];
        for (name, bytes) in [
            (LINUX, tar_files(&["smd"], false)),
            (LINUX_GUI, tar_files(&["smd-gui"], false)),
            (WINDOWS, zip_files(&["smd.exe", "smd-gui.exe"])),
        ] {
            fs::write(bundle.join(name), &bytes).unwrap();
            sums.push_str(&format!("{}  {name}\n", sha256(&bytes)));
            assets.push(Asset {
                name: name.into(),
                bytes: bytes.len() as u64,
            });
        }
        fs::write(bundle.join("SHA256SUMS"), &sums).unwrap();
        let now = time::OffsetDateTime::now_utc().unix_timestamp();
        let manifest = Manifest {
            product: "suck-my-disk".into(),
            channel: "stable".into(),
            version: "v9.8.7".into(),
            published: now - 60,
            expires: now + 3600,
            checksums_sha256: sha256(sums.as_bytes()),
            assets,
        };
        let fixture = Self {
            home,
            bundle,
            key,
            public,
            manifest,
        };
        fixture.sign();
        fixture
    }
    fn sign(&self) {
        let bytes = serde_json::to_vec(&self.manifest).unwrap();
        let sig = self.key.sign(&bytes);
        fs::write(self.bundle.join("release.json"), bytes).unwrap();
        fs::write(
            self.bundle.join("release.json.sig"),
            hex::encode(sig.to_bytes()),
        )
        .unwrap();
    }
    fn check(&self) -> Result<CheckedUpdate, String> {
        check(&self.bundle, Some(&self.public), false)
    }
    fn stage(&self, dest: &Path) -> Result<StagedUpdate, String> {
        stage(&self.bundle, Some(&self.public), false, dest)
    }
    fn dest(&self) -> PathBuf {
        self.home.path().join("verified release")
    }
}

#[test]
fn review_binds_the_exact_signed_manifest_even_when_displayed_fields_match() {
    let mut f = Fixture::new();
    let reviewed = f.check().unwrap();
    f.manifest.published -= 1;
    f.sign();
    let new = f.check().unwrap();
    assert_eq!(
        serde_json::to_vec(&reviewed).unwrap(),
        serde_json::to_vec(&new).unwrap()
    );
    assert_ne!(reviewed, new);
    assert!(stage_checked(&f.bundle, Some(&f.public), false, &f.dest(), &reviewed).is_err());
    assert!(!f.dest().exists());
}

#[test]
fn preflight_is_read_only_and_drafts_require_separate_signing() {
    let f = Fixture::new();
    let list = f.bundle.join("SHA256SUMS");
    let portable = fs::read_to_string(&list).unwrap();
    let mut all = portable.clone();
    for kind in ["cli", "gui"] {
        for name in [
            format!("smd-{kind}_9.8.7_amd64.deb"),
            format!("smd-{kind}-9.8.7-windows-x64-setup.exe"),
        ] {
            all.push_str(&format!("{}  {name}\n", "ab".repeat(32)));
        }
    }
    fs::write(&list, &all).unwrap();
    // The signed updater must not adopt the more permissive input list.
    assert!(checksums(all.as_bytes()).is_err());
    let checked = preflight::prepare(&f.bundle, None, "9.8.7").unwrap();
    assert_eq!(checked.portable_sha256.len(), 3);
    assert!(!checked.unsigned_draft_written);
    let dir = f.dest();
    assert!(!dir.exists());
    assert!(preflight::prepare(&f.bundle, Some(&dir), "9.8.7-beta.1").is_err());
    assert!(preflight::prepare(&f.bundle, Some(&dir), "9.8.8").is_err());
    assert!(!dir.exists());
    let draft = preflight::prepare(&f.bundle, Some(&dir), "9.8.7").unwrap();
    assert!(draft.unsigned_draft_written);
    assert_eq!(fs::read_to_string(&list).unwrap(), all);
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 5);
    assert!(!dir.join("release.json.sig").exists());
    assert!(check(&dir, Some(&f.public), false).is_err());
    assert!(preflight::prepare(&f.bundle, Some(&dir), "9.8.7").is_err());
    let body = fs::read(dir.join("release.json")).unwrap();
    let manifest: Manifest = serde_json::from_slice(&body).unwrap();
    assert_eq!(manifest.expires - manifest.published, 30 * 86400);
    assert_eq!(manifest.assets.len(), 3);
    let sig = f.key.sign(&body);
    fs::write(dir.join("release.json.sig"), hex::encode(sig.to_bytes())).unwrap();
    for gui in [true, false] {
        let verified = check(&dir, Some(&f.public), gui).unwrap();
        assert_eq!(verified.sha256, checked.portable_sha256[&verified.archive]);
    }
}

#[test]
fn preflight_refuses_bad_inputs_on_any_platform_and_leaves_no_draft() {
    let f = Fixture::new();
    let list = f.bundle.join("SHA256SUMS");
    let sums = fs::read_to_string(&list).unwrap();
    for invalid in [
        format!("{sums}{sums}"),
        format!("{sums}{}  ../unexpected.exe\n", "aa".repeat(32)),
        sums.lines().skip(1).collect::<Vec<_>>().join("\n"),
    ] {
        fs::write(&list, invalid).unwrap();
        assert!(preflight::prepare(&f.bundle, Some(&f.dest()), "9.8.7").is_err());
        assert!(!f.dest().exists());
    }
    fs::write(&list, &sums).unwrap();
    for name in [WINDOWS, LINUX, LINUX_GUI] {
        let path = f.bundle.join(name);
        let original = fs::read(&path).unwrap();
        fs::write(&path, b"changed").unwrap();
        assert!(preflight::prepare(&f.bundle, Some(&f.dest()), "9.8.7").is_err());
        assert!(!f.dest().exists());
        fs::write(&path, original).unwrap();
    }
}

#[test]
fn reviewed_version_cannot_be_replaced_by_another_validly_signed_release() {
    let mut f = Fixture::new();
    let reviewed = f.check().unwrap();
    f.manifest.version = "9.8.8".into();
    f.sign();
    assert!(f.check().is_ok());
    assert!(stage_checked(&f.bundle, Some(&f.public), false, &f.dest(), &reviewed).is_err());
    assert!(!f.dest().exists());
    stage_checked(
        &f.bundle,
        Some(&f.public),
        false,
        &f.dest(),
        &f.check().unwrap(),
    )
    .unwrap();
}

#[test]
fn compares_numeric_stable_versions_and_rejects_ambiguous_tags() {
    assert_eq!(version("v0.4.1"), version("0.4.1"));
    assert_eq!(version("0.5"), version("0.5.0"));
    assert!(version("0.4.10").unwrap() > version("0.4.9").unwrap());
    assert!(version("1.0.0").unwrap() > version("0.99.99").unwrap());
    for invalid in [
        "",
        "v",
        "0.5.0-beta",
        "0..1",
        "1.x",
        "-1.0",
        "0.5 ",
        "0.1.0+local",
        "0.01.0",
    ] {
        assert!(version(invalid).is_err());
    }
}

#[test]
fn selects_and_verifies_the_signed_platform_archive_and_checksum() {
    let f = Fixture::new();
    for gui in [false, true] {
        let release = check(&f.bundle, Some(&f.public), gui).unwrap();
        assert_eq!(release.archive, platform(gui).unwrap());
        assert_eq!(release.version, "9.8.7");
        let bytes = fs::read(f.bundle.join(release.archive)).unwrap();
        assert_eq!(release.sha256, sha256(&bytes));
        assert_eq!(release.bytes, bytes.len() as u64);
    }
    assert!(!f.dest().exists());
}

#[test]
fn refuses_missing_and_duplicate_assets_prereleases_and_wrong_products() {
    let mut f = Fixture::new();
    let removed = f.manifest.assets.pop().unwrap();
    f.sign();
    assert!(f.check().is_err());
    f.manifest.assets.push(removed);
    f.manifest.assets.push(Asset {
        name: LINUX.into(),
        bytes: 4,
    });
    f.sign();
    assert!(f.check().is_err());
    f.manifest.assets.pop();
    f.manifest.channel = "preview".into();
    f.sign();
    assert!(f.check().is_err());
    f.manifest.channel = "stable".into();
    f.manifest.version = "0.9.0-beta".into();
    f.sign();
    assert!(f.check().is_err());
    f.manifest.version = "9.8.7".into();
    f.manifest.product = "different".into();
    f.sign();
    assert!(f.check().is_err());
}

#[test]
fn offline_manifest_rejects_remote_locations_and_path_traversal() {
    let f = Fixture::new();
    for bad in [
        "https://github.com/release",
        "http://example.org/archive",
        "../smd-linux-x64.tar.gz",
        "C:\\smd.exe",
    ] {
        let sums = format!("{}  {bad}\n", "ab".repeat(32));
        assert!(checksums(sums.as_bytes()).is_err());
    }
    let mut body = serde_json::to_value(&f.manifest).unwrap();
    body["url"] = serde_json::json!("https://github.com/");
    assert!(serde_json::from_value::<Manifest>(body).is_err());
}

#[test]
fn blocks_old_releases_and_expired_or_future_metadata() {
    assert!(upgrade_version("0.5", "0.5.0").is_err());
    assert!(upgrade_version("0.5.0", "0.5.1").is_err());
    assert!(upgrade_version("0.5.0", "0.5.0-alpha.1").is_ok());
    let mut f = Fixture::new();
    f.manifest.version = "0.0.1".into();
    f.sign();
    assert!(f.check().is_err());
    f.manifest.version = "9.8.7".into();
    f.manifest.expires = f.manifest.published + 1;
    f.sign();
    assert!(f.check().is_err());
    f.manifest.published += 7200;
    f.manifest.expires = f.manifest.published + 86400;
    f.sign();
    assert!(f.check().is_err());
}

#[test]
fn archives_reject_links_unknown_names_duplicates_and_wrong_architectures() {
    assert!(archive::inspect(LINUX, &tar_files(&["smd"], true)).is_err());
    assert!(archive::inspect(LINUX, &tar_files(&["smd", "smd"], false)).is_err());
    assert!(archive::inspect(LINUX_GUI, &tar_files(&["smd"], false)).is_err());
    assert!(
        archive::inspect(
            WINDOWS,
            &zip_files(&["smd.exe", "smd-gui.exe", "extra.dll"])
        )
        .is_err()
    );
    assert!(archive::inspect(WINDOWS, &zip_files(&["smd.exe"])).is_err());
    assert!(archive::inspect(LINUX, &zip_files(&["smd.exe"])).is_err());
    assert!(archive::inspect(LINUX, &tar_files(&["smd"], false)).is_ok());
    assert!(archive::inspect(WINDOWS, &zip_files(&["smd.exe", "smd-gui.exe"])).is_ok());
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    writer
        .add_symlink("smd.exe", "../other.exe", options)
        .unwrap();
    writer.start_file("smd-gui.exe", options).unwrap();
    writer.write_all(&pe("smd-gui.exe")).unwrap();
    assert!(archive::inspect(WINDOWS, &writer.finish().unwrap().into_inner()).is_err());
    let mut wrong = elf();
    wrong[18] = 0xb7;
    let mut package = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    let mut header = tar::Header::new_gnu();
    header.set_size(wrong.len() as u64);
    header.set_cksum();
    package
        .append_data(&mut header, "smd", wrong.as_slice())
        .unwrap();
    let compressed = package.into_inner().unwrap().finish().unwrap();
    assert!(archive::inspect(LINUX, &compressed).is_err());
}

#[test]
fn zip_rejects_duplicate_names_and_disagreement_between_local_and_directory_headers() {
    let bytes = zip_files(&["smd.exe", "smd-gui.exe", "LICENSE"]);
    let entries = bytes
        .windows(7)
        .enumerate()
        .filter_map(|(i, w)| (w == b"LICENSE").then_some(i))
        .collect::<Vec<_>>();
    assert_eq!(entries.len(), 2);
    for changes in [1, 2] {
        let mut modified = bytes.clone();
        for &pos in entries.iter().take(changes) {
            modified[pos..pos + 7].copy_from_slice(b"smd.exe");
        }
        assert!(archive::inspect(WINDOWS, &modified).is_err());
    }
}

#[test]
fn architecture_magic_alone_does_not_authorize_truncated_or_non_executable_images() {
    for index in [70, 84, 86, 88, 104, 156] {
        let archive = zip_data(&["smd.exe", "smd-gui.exe"], |name| {
            let mut image = pe(name);
            image[index] = 0;
            image
        });
        assert!(archive::inspect(WINDOWS, &archive).is_err());
    }
    let short = zip_data(&["smd.exe", "smd-gui.exe"], |name| pe(name)[..70].to_vec());
    assert!(archive::inspect(WINDOWS, &short).is_err());
    for index in [6, 16, 20, 24, 32, 52, 54, 56] {
        let mut bytes = elf();
        bytes[index] = 0;
        let mut package = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
        let mut header = tar::Header::new_gnu();
        header.set_size(bytes.len() as u64);
        package
            .append_data(&mut header, "smd", bytes.as_slice())
            .unwrap();
        let compressed = package.into_inner().unwrap().finish().unwrap();
        assert!(archive::inspect(LINUX, &compressed).is_err());
    }
}

#[test]
fn checksum_list_requires_a_full_hex_digest_and_unambiguous_exact_names() {
    let good = format!(
        "{}  {LINUX}\n{} *{WINDOWS}\n",
        "ab".repeat(32),
        "CD".repeat(32)
    );
    let parsed = checksums(good.as_bytes()).unwrap();
    assert_eq!(parsed[WINDOWS], "cd".repeat(32));
    assert_eq!(parsed[LINUX], "ab".repeat(32));
    assert!(!parsed.contains_key(LINUX_GUI));
    assert!(checksums(format!("{good}{good}").as_bytes()).is_err());
    for bad in ["short".into(), "zz".repeat(32)] {
        assert!(checksums(format!("{bad}  {LINUX}").as_bytes()).is_err());
    }
}

#[test]
fn absent_unknown_or_weak_keys_and_tampered_signatures_are_never_trusted() {
    let f = Fixture::new();
    let wrong = hex::encode(random_key().verifying_key().as_bytes());
    for key in [
        None,
        Some(wrong.as_str()),
        Some("bad"),
        Some(&"00".repeat(32)),
    ] {
        assert!(stage(&f.bundle, key, false, &f.dest()).is_err());
    }
    let manifest = f.bundle.join("release.json");
    let mut bytes = fs::read(&manifest).unwrap();
    bytes.push(b' ');
    fs::write(&manifest, bytes).unwrap();
    assert!(f.check().is_err());
    assert!(!f.dest().exists());
}

#[test]
fn stage_rechecks_archive_and_sum_bytes_after_a_successful_check() {
    let f = Fixture::new();
    let release = f.check().unwrap();
    let path = f.bundle.join(release.archive);
    let mut bytes = fs::read(&path).unwrap();
    bytes[0] ^= 1;
    fs::write(&path, &bytes).unwrap();
    assert!(f.stage(&f.dest()).is_err());
    bytes[0] ^= 1;
    fs::write(&path, bytes).unwrap();
    fs::write(f.bundle.join("SHA256SUMS"), b"replacement").unwrap();
    assert!(f.stage(&f.dest()).is_err());
    assert!(!f.dest().exists());
}

#[test]
fn staging_is_atomic_and_withdrawal_preserves_the_existing_installation() {
    let f = Fixture::new();
    let old = f.home.path().join("installed");
    fs::write(&old, b"unchanged").unwrap();
    let staged = f.stage(&f.dest()).unwrap();
    assert_eq!(staged.directory, f.dest());
    for name in &staged.update.files {
        assert!(staged.directory.join(name).is_file());
    }
    let withdrawn = rollback(&staged).unwrap();
    assert!(!f.dest().exists());
    assert!(withdrawn.is_dir());
    assert_eq!(fs::read(old).unwrap(), b"unchanged");
    assert!(rollback(&staged).is_err());
}

#[test]
fn staging_rejects_existing_even_empty_destinations_and_unsafe_locations() {
    let f = Fixture::new();
    fs::create_dir(f.dest()).unwrap();
    assert!(f.stage(&f.dest()).is_err());
    assert!(f.stage(&f.bundle.join("new")).is_err());
    assert!(f.stage(&f.home.path().join(".ssh")).is_err());
    assert!(f.stage(&f.home.path().join("missing/child")).is_err());
    assert_eq!(fs::read_dir(f.dest()).unwrap().count(), 0);
}

#[test]
fn withdrawal_refuses_changed_files_and_keeps_unrelated_downloads() {
    let f = Fixture::new();
    let old = f.home.path().join("previous-release.zip");
    fs::write(&old, b"old").unwrap();
    let staged = f.stage(&f.dest()).unwrap();
    fs::write(staged.directory.join(&staged.update.files[0]), b"changed").unwrap();
    assert!(rollback(&staged).is_err());
    assert_eq!(fs::read(old).unwrap(), b"old");
    assert!(staged.directory.exists());
}

#[test]
fn staged_binaries_are_data_only_and_no_relaunch_helper_is_created() {
    let f = Fixture::new();
    let staged = f.stage(&f.dest()).unwrap();
    assert_eq!(fs::read_dir(f.home.path()).unwrap().count(), 2);
    assert_eq!(
        fs::read_dir(&staged.directory).unwrap().count(),
        staged.update.files.len()
    );
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::PermissionsExt;
        for file in staged.update.files {
            assert_eq!(
                fs::metadata(staged.directory.join(file))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o111,
                0
            );
        }
    }
}
