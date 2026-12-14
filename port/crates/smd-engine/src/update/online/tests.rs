use super::*;
use crate::update::{
    tests::{random_key, tar_files, zip_files},
    transport::REPO,
};
use ed25519_dalek::{Signer, SigningKey};
use serde_json::{Value, json};
use std::{cell::RefCell, fs, sync::atomic::Ordering};

static RUN: AtomicBool = AtomicBool::new(false);
const VERSION: &str = "9.8.7-beta.2";
struct Mirror {
    key: SigningKey,
    entries: Files,
    log: RefCell<Vec<String>>,
}
fn listing(version: &str, pre: bool) -> Value {
    json!({"tag_name":format!("port-v{version}"),"prerelease":pre,"draft":false,"html_url":"https://ignored.invalid/","assets":[{"browser_download_url":"file:///untrusted"}]})
}

impl Mirror {
    fn new() -> Self {
        let key = random_key();
        let mut entries = Files::new();
        let mut assets = Vec::new();
        for name in feed::names(VERSION) {
            let bytes = match name.as_str() {
                WINDOWS => zip_files(&["smd.exe", "smd-gui.exe"]),
                LINUX => tar_files(&["smd"], false),
                LINUX_GUI => tar_files(&["smd-gui"], false),
                _ => b"test-only".to_vec(),
            };
            assets.push(Entry {
                name: name.clone(),
                bytes: bytes.len() as u64,
                sha256: sha256(&bytes),
            });
            entries.insert(name, bytes);
        }
        let now = crate::store::now();
        let manifest = Release {
            schema: 2,
            product: "suck-my-disk".into(),
            channel: Channel::Beta,
            version: VERSION.into(),
            published: now - 60,
            expires: now + 3600,
            notes: "修复扫描\nRelease".into(),
            assets,
        };
        let raw = serde_json::to_vec(&manifest).unwrap();
        let sig = hex::encode(key.sign(&raw).to_bytes());
        entries.insert(feed::SIGNATURE.into(), sig.into_bytes());
        entries.insert(feed::MANIFEST.into(), raw);
        entries.insert(
            "list".into(),
            serde_json::to_vec(&[listing(VERSION, true)]).unwrap(),
        );
        Self {
            key,
            entries,
            log: RefCell::new(Vec::new()),
        }
    }
    fn check(&self) -> Result<Option<Offer>, String> {
        query(
            self,
            &self.key.verifying_key(),
            Channel::Beta,
            false,
            false,
            &RUN,
        )
    }
    fn staged(&self) -> Offer {
        let o = self.check().unwrap().unwrap();
        let mut proof = o.proof;
        proof.stage_only = true;
        let doc = feed::verify(
            &proof.raw,
            &proof.sig,
            &self.key.verifying_key(),
            Channel::Beta,
            crate::store::now(),
        )
        .unwrap();
        offer(doc, proof, false).unwrap()
    }
}
impl Fetch for Mirror {
    fn get(&self, url: &str, limit: u64, cancel: &AtomicBool) -> Result<Vec<u8>, String> {
        active(cancel)?;
        self.log.borrow_mut().push(url.to_owned());
        let key =
            if url == format!("https://api.github.com/repos/{REPO}/releases?per_page=30&page=1") {
                "list"
            } else {
                url.strip_prefix(&format!(
                    "https://github.com/{REPO}/releases/download/port-v{VERSION}/"
                ))
                .ok_or("unexpected request")?
            };
        self.entries
            .get(key)
            .filter(|b| b.len() as u64 <= limit)
            .cloned()
            .ok_or_else(|| "No such resource".into())
    }
}

#[test]
fn stable_beta_and_unrelated_tags_never_cross_release_boundaries() {
    let mut m = Mirror::new();
    let mut draft = listing("99.0.0", false);
    draft["draft"] = true.into();
    m.entries.insert(
        "list".into(),
        serde_json::to_vec(&[
            draft,
            listing("10.1.0-beta.10", true),
            listing("10.1.0-beta.9", true),
            listing("10.1.0", true),
            listing("9.2.0", false),
            listing("10.0.0", false),
            listing("120.0.0-rc.1", true),
            listing("11.1.0+abc", false),
            listing("11.1.0-beta.1", false),
            json!({"tag_name":"v100.0.0","prerelease":false,"draft":false}),
        ])
        .unwrap(),
    );
    assert_eq!(
        feed::latest(&m, Channel::Beta, &RUN).unwrap().unwrap(),
        "10.1.0-beta.10"
    );
    assert_eq!(
        feed::latest(&m, Channel::Stable, &RUN).unwrap().unwrap(),
        "10.0.0"
    );
    m.entries.insert(
        "list".into(),
        serde_json::to_vec(&[
            listing(env!("CARGO_PKG_VERSION"), true),
            listing("0.0.1", false),
        ])
        .unwrap(),
    );
    assert!(m.check().unwrap().is_none());
}

#[test]
fn signed_offer_and_selected_artifact_are_bound_through_download() {
    let mut m = Mirror::new();
    let item = m.staged();
    let rendered = serde_json::to_value(&item).unwrap();
    assert_eq!(rendered["notes"], "修复扫描\nRelease");
    assert!(rendered.get("proof").is_none());
    assert_eq!(m.log.borrow().len(), 3);
    let key = m.key.verifying_key();
    let downloaded = fetch(&item, &key, Some(&m), &RUN).unwrap();
    assert_eq!(downloaded.data.len(), 1);
    assert_eq!(m.log.borrow().len(), 4);
    let mut replacement = item.clone();
    replacement.notes = "replacement".into();
    assert!(fetch(&replacement, &key, Some(&m), &RUN).is_err());
    assert!(fetch(&item, &random_key().verifying_key(), Some(&m), &RUN).is_err());
    assert_eq!(m.log.borrow().len(), 4);
    m.entries.get_mut(platform(false).unwrap()).unwrap()[0] ^= 1;
    assert!(fetch(&item, &key, Some(&m), &RUN).is_err());
}

#[test]
fn offline_mirror_checks_the_same_bytes_and_never_calls_network() {
    let mut m = Mirror::new();
    let mut item = m.staged();
    let dir = tempfile::tempdir().unwrap();
    let filename = platform(false).unwrap();
    let file = dir.path().join(filename);
    fs::write(&file, &m.entries[filename]).unwrap();
    item.proof.source = Some(dir.path().to_owned());
    m.entries.clear();
    let key = m.key.verifying_key();
    assert!(fetch(&item, &key, None, &RUN).is_ok());
    fs::write(&file, b"modified").unwrap();
    assert!(fetch(&item, &key, None, &RUN).is_err());
    assert_eq!(m.log.borrow().len(), 3);
}

#[test]
fn rejects_even_valid_signatures_on_bad_channels_lifetimes_inventory_and_sizes() {
    let m = Mirror::new();
    let key = m.key.verifying_key();
    let now = crate::store::now();
    let original: Value = serde_json::from_slice(&m.entries[feed::MANIFEST]).unwrap();
    let test = |v: &Value| {
        let raw = serde_json::to_vec(v).unwrap();
        let sig = hex::encode(m.key.sign(&raw).to_bytes());
        feed::verify(&raw, sig.as_bytes(), &key, Channel::Beta, now)
    };
    assert!(test(&original).is_ok());
    assert!(
        feed::verify(
            &m.entries[feed::MANIFEST],
            &m.entries[feed::SIGNATURE],
            &key,
            Channel::Stable,
            now
        )
        .is_err()
    );
    for (field, value) in [
        ("schema", json!(1)),
        ("product", json!("other")),
        ("channel", json!("stable")),
        ("version", json!("0.0.1-beta.1")),
        ("version", json!("9.8.7-rc.3")),
        ("published", json!(now + 1)),
        ("expires", json!(now)),
        ("expires", json!(now + 91 * 86400)),
        ("notes", json!("a".repeat(8193))),
        ("notes", json!("bad\0")),
        ("url", json!("https://example.org")),
    ] {
        let mut v = original.clone();
        v[field] = value;
        assert!(test(&v).is_err(), "{field}");
    }
    for (field, value) in [
        ("name", original["assets"][1]["name"].clone()),
        ("name", json!("../smd")),
        ("bytes", json!(0)),
        ("bytes", json!(67108865)),
        ("sha256", json!("0".repeat(63))),
    ] {
        let mut v = original.clone();
        v["assets"][0][field] = value;
        assert!(test(&v).is_err(), "{field}");
    }
    let mut v = original.clone();
    v["assets"].as_array_mut().unwrap().pop();
    assert!(test(&v).is_err());
}

#[test]
fn missing_signature_or_changed_tag_never_authorizes_download() {
    let mut m = Mirror::new();
    m.entries.get_mut(feed::MANIFEST).unwrap().push(b' ');
    assert!(m.check().is_err());
    m.entries.remove(feed::SIGNATURE);
    assert!(m.check().is_err());
    let mut m = Mirror::new();
    m.entries.insert(
        "list".into(),
        serde_json::to_vec(&[listing("21.0.0", false)]).unwrap(),
    );
    assert!(m.check().is_err());
    assert!(!m.log.borrow().iter().any(|s| s.contains("untrusted")));
}

#[test]
fn cancellation_stops_before_contacting_a_source() {
    let m = Mirror::new();
    let cancel = AtomicBool::new(false);
    cancel.store(true, Ordering::Release);
    assert!(
        query(
            &m,
            &m.key.verifying_key(),
            Channel::Beta,
            true,
            true,
            &cancel
        )
        .is_err()
    );
    assert!(m.log.borrow().is_empty());
}
