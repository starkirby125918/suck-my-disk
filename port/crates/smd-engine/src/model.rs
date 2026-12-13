use serde::{Deserialize, Serialize};
use smd_core::Index;
use std::collections::BTreeMap;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};

pub fn iso_time(unix: i64) -> String {
    OffsetDateTime::from_unix_timestamp(unix)
        .ok()
        .and_then(|d| d.format(&Rfc3339).ok())
        .unwrap_or_default()
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(into = "u8", try_from = "u8")]
#[repr(u8)]
pub enum Tier {
    Lossless,
    Regenerable,
    Yours,
    #[default]
    Guide,
    Erase,
}

impl From<Tier> for u8 {
    fn from(value: Tier) -> Self {
        value as u8
    }
}
impl TryFrom<u8> for Tier {
    type Error = &'static str;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        [
            Self::Lossless,
            Self::Regenerable,
            Self::Yours,
            Self::Guide,
            Self::Erase,
        ]
        .get(value as usize)
        .copied()
        .ok_or("invalid tier")
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Delete {
        path: String,
    },
    DeleteAll {
        paths: Vec<String>,
    },
    Trash {
        path: String,
    },
    Command {
        argv: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        cwd: Option<String>,
    },
    Erase {
        db: String,
        sql: Vec<String>,
    },
    Compound {
        actions: Vec<Action>,
    },
    #[default]
    #[serde(with = "empty")]
    None,
}

// Swift encodes a case without associated values as an empty object.
mod empty {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Empty {}
    pub fn serialize<S: Serializer>(s: S) -> Result<S::Ok, S::Error> {
        Empty {}.serialize(s)
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<(), D::Error> {
        Empty::deserialize(d).map(|_| ())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Item {
    pub id: String,
    pub label: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub bytes: u64,
    pub estimate: u64,
    pub estimate_is_lower_bound: bool,
    pub tier: Tier,
    pub action: Action,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restore: Option<String>,
    pub reason: String,
    pub preselected: bool,
    pub warnings: Vec<String>,
    pub covers: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub records: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<serde_json::Value>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Thing {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    pub bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub created_at: String,
    pub volume_total: u64,
    pub volume_free: u64,
    pub scanned: u64,
    pub things: Vec<Thing>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Options {
    pub zh: bool,
    pub days: u32,
    pub threads: usize,
    pub external: bool,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            zh: false,
            days: 30,
            threads: 0,
            external: false,
        }
    }
}
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub report: Report,
    pub index: Index,
    pub generation: String,
    pub options: Options,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    pub plan_id: String,
    pub generation: String,
    pub expires_at: String,
    pub items: Vec<Item>,
    pub freed: u64,
    #[serde(default)]
    pub recycled_bytes: u64,
    #[serde(default)]
    pub linked_bytes: u64,
    pub warnings: Vec<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Outcome {
    pub ts: String,
    pub item_id: String,
    pub label: String,
    pub status: String,
    pub message: String,
    pub path: Option<String>,
    pub restore: Option<String>,
    pub free_before: u64,
    pub free_after: u64,
    pub action: String,
    /// Legacy rows predate recovery receipts. Never infer them from paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub recoveries: Vec<Recovery>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recovery {
    pub id: String,
    pub path: String,
    pub restored: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestorePlan {
    pub plan_id: String,
    pub expires_at: String,
    pub recovery: Recovery,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct History {
    pub day: String,
    pub used: u64,
    pub free: u64,
    pub scanned: u64,
    pub categories: BTreeMap<String, u64>,
    pub things: Vec<HistoricThing>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HistoricThing {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub bytes: u64,
}
