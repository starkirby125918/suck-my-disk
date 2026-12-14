//! Persist scheduling preferences, never an install grant or download address.
use serde::{Deserialize, Serialize};
use smd_engine::update::{self, Channel};
use std::{
    fs,
    io::{Read, Write},
    path::Path,
};

pub(super) const DAY: i64 = 86_400;
pub(super) const RETRY: i64 = 3_600;
const FILE: &str = "update-preferences.json";

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Preferences {
    pub channel: Channel,
    pub auto_check: bool,
    pub auto_download: bool,
    pub sync_cli: bool,
    pub last_check: i64,
    pub next_check: i64,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            channel: Channel::current(),
            auto_check: true,
            auto_download: false,
            sync_cli: false,
            last_check: 0,
            next_check: 0,
        }
    }
}

const INVALID: &str = "Check update-preferences.json in your state directory / 请检查状态目录中的 update-preferences.json";

fn regular(file: &Path) -> Result<bool, String> {
    match fs::symlink_metadata(file) {
        Ok(meta) if meta.is_file() && meta.len() <= 2048 => {
            #[cfg(windows)]
            smd_platform::verify_state_file(file).map_err(|_| INVALID)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 || meta.mode() & 0o022 != 0 {
                    return Err(INVALID.to_owned());
                }
            }
            Ok(true)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        _ => Err(INVALID.to_owned()),
    }
}

impl Preferences {
    pub fn load() -> Result<Self, String> {
        Self::read(&update::settings_directory()?)
    }

    fn read(dir: &Path) -> Result<Self, String> {
        let file = dir.join(FILE);
        if !regular(&file)? {
            return Ok(Self::default());
        }
        let mut bytes = Vec::new();
        fs::File::open(file)
            .and_then(|f| f.take(2049).read_to_end(&mut bytes))
            .map_err(|_| INVALID)?;
        let prefs: Self = serde_json::from_slice(&bytes).map_err(|_| INVALID)?;
        if bytes.len() > 2048
            || prefs.last_check < 0
            || prefs.next_check < 0
            || (prefs.sync_cli && !cfg!(windows))
            || (prefs.auto_download && !prefs.auto_check)
        {
            return Err(INVALID.to_owned());
        }
        Ok(prefs)
    }

    pub fn save(self) -> Result<(), String> {
        self.write(&update::settings_directory()?)
    }

    fn write(self, dir: &Path) -> Result<(), String> {
        let file = dir.join(FILE);
        regular(&file)?;
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|_| INVALID)?;
        let bytes = serde_json::to_vec(&self).map_err(|_| INVALID)?;
        tmp.write_all(&bytes)
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| INVALID)?;
        tmp.persist(file).map_err(|_| INVALID)?;
        Ok(())
    }

    pub fn due(self, now: i64) -> bool {
        self.auto_check && (now >= self.next_check || self.next_check.saturating_sub(now) > DAY)
    }
    pub fn record(&mut self, now: i64, success: bool) {
        if success {
            self.last_check = now;
        }
        self.next_check = now.saturating_add(if success { DAY } else { RETRY });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schedule_survives_restart_and_retries_failures_without_trusting_a_future_clock() {
        let dir = tempfile::tempdir().unwrap();
        let mut p = Preferences::read(dir.path()).unwrap();
        assert!(p.due(10));
        p.record(10, true);
        p.write(dir.path()).unwrap();
        let mut restored = Preferences::read(dir.path()).unwrap();
        assert_eq!(p, restored);
        assert!(!restored.due(10 + DAY - 1));
        assert!(restored.due(10 + DAY));
        assert!(restored.due(1)); // clock moved back
        restored.record(10 + DAY, false);
        assert!(!restored.due(10 + DAY + RETRY - 1));
        assert!(restored.due(10 + DAY + RETRY));
        assert_eq!(restored.last_check, 10);
        restored.auto_check = false;
        assert!(!restored.due(i64::MAX));
    }

    #[test]
    fn forged_installer_preferences_and_shared_files_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(FILE);
        let mut object = serde_json::to_value(Preferences::default()).unwrap();
        object["onExit"] = serde_json::json!(true);
        fs::write(&file, object.to_string()).unwrap();
        assert!(Preferences::read(dir.path()).is_err());
        fs::write(&file, vec![0; 2049]).unwrap();
        assert!(Preferences::read(dir.path()).is_err());
        fs::write(&file, b"keep").unwrap();
        fs::hard_link(&file, dir.path().join("other")).unwrap();
        assert!(Preferences::read(dir.path()).is_err());
        assert!(Preferences::default().write(dir.path()).is_err());
        assert_eq!(fs::read(&file).unwrap(), b"keep");
    }
}
