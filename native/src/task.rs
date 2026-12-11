//! Resumable workflow metadata. Never a permission grant or proof of current files.
use crate::types::{Config, Dialog};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Component, Path},
};
pub fn deserialize_checkpoints<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, TaskCheckpoint>, D::Error> {
    let value = serde_json::Value::deserialize(deserializer)?;
    let mut result = BTreeMap::new();
    if let Some(entries) = value.as_object() {
        for (key, value) in entries.iter().take(100) {
            if key.len() > 128 || key.chars().any(char::is_control) {
                continue;
            }
            if let Ok(checkpoint) = serde_json::from_value::<TaskCheckpoint>(value.clone()) {
                if checkpoint.validate() {
                    result.insert(key.clone(), checkpoint);
                }
            }
        }
    }
    Ok(result)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    Running,
    Paused,
    Blocked,
    Review,
    Cancelled,
}
/// Execution metadata only. Never a replacement for verified state or a file hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcome { Completed, Failed, Rejected, Cancelled, Unknown }
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCache { None, SameTurn }
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolReceipt {
    pub outcome: ToolOutcome,
    pub dispatched: bool,
    pub cache: ToolCache,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}
impl ToolReceipt {
    /// Completion describes execution, not verification of the user's goal.
    pub fn display_summary(&self) -> String {
        let state = match self.outcome {
            ToolOutcome::Completed => "Вызов завершён",
            ToolOutcome::Failed => "Ошибка вызова",
            ToolOutcome::Rejected => "Отклонено",
            ToolOutcome::Cancelled => "Отменено",
            ToolOutcome::Unknown => "Результат неизвестен",
        };
        let mut parts = vec![state.to_owned()];
        if self.cache == ToolCache::SameTurn { parts.push("из кеша текущего хода".into()); }
        else if !self.dispatched { parts.push("не запускалось".into()); }
        if let Some(ms) = self.duration_ms.filter(|_| self.dispatched && self.cache == ToolCache::None) {
            parts.push(if ms < 1000 { format!("{ms} мс") } else { format!("{:.1} с", ms as f64 / 1000.0) });
        }
        parts.join(" · ")
    }
    pub fn validate(&self) -> bool {
        (!self.duration_ms.is_some() || self.dispatched)
            && self.duration_ms.is_none_or(|ms| ms <= 86_400_000)
            && (self.cache != ToolCache::SameTurn || (!self.dispatched && self.duration_ms.is_none()))
            && (self.outcome != ToolOutcome::Rejected || !self.dispatched)
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskEvidence {
    pub tool: String,
    pub action: String,
    pub target: String,
    pub state: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sha256: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt: Option<ToolReceipt>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskCheckpoint {
    pub request_index: usize,
    pub request_hash: String,
    pub workspace: String,
    pub project: Option<String>,
    pub status: TaskStatus,
    pub phase: String,
    pub steps: u32,
    pub calls: u32,
    pub evidence: Vec<TaskEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inflight: Option<TaskEvidence>,
}
pub fn is_continuation(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let text = lower.trim_end_matches(['.', '!', ',']);
    matches!(
        text,
        "продолжай"
            | "продолжай по задаче"
            | "продолжай задачу"
            | "давай продолжим"
            | "продолжи"
            | "согласен, продолжай"
            | "хорошо, продолжай"
            | "да, продолжай"
            | "continue"
            | "continue the task"
    )
}
fn origin(dialog: &Dialog) -> Option<usize> {
    dialog
        .messages
        .iter()
        .enumerate()
        .rev()
        .find(|(_, m)| m.role == "user" && !is_continuation(&m.content))
        .map(|(i, _)| i)
}
fn hash(text: &str) -> String {
    format!("{:x}", Sha256::digest(text.as_bytes()))
}
fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn text(s: &str, max: usize) -> bool {
    s.len() <= max && !s.chars().any(char::is_control)
}
impl TaskEvidence {
    pub fn validate(&self) -> bool {
        [
            (&self.tool, 48),
            (&self.action, 48),
            (&self.state, 48),
            (&self.detail, 512),
            (&self.target, 1024),
        ]
        .iter()
        .all(|(s, n)| text(s, *n))
            && self.receipt.as_ref().is_none_or(ToolReceipt::validate)
            && !self.tool.is_empty()
            && !self.state.is_empty()
            && (if ["read_public_page", "browser_site"].contains(&self.tool.as_str())
                && !self.target.is_empty()
            {
                reqwest::Url::parse(&self.target).is_ok_and(|u| {
                    matches!(u.scheme(), "http" | "https")
                        && u.host_str().is_some()
                        && u.username().is_empty()
                        && u.password().is_none()
                        && u.query().is_none()
                        && u.fragment().is_none()
                })
            } else {
                !self.target.contains([':', '\\'])
                    && !self.target.starts_with('/')
                    && !self.target.split('/').any(|p| matches!(p, ".."))
            })
            && self.sha256.as_ref().is_none_or(|s| hex(s))
    }
}
impl TaskCheckpoint {
    pub fn new(config: &Config, dialog: &Dialog) -> Option<Self> {
        let index = origin(dialog)?;
        let checkpoint = Self {
            request_index: index,
            request_hash: hash(&dialog.messages[index].content),
            workspace: config.workspace.clone(),
            project: dialog.project.clone(),
            status: TaskStatus::Running,
            phase: "Начало задачи".into(),
            steps: 0,
            calls: 0,
            evidence: vec![],
            inflight: None,
        };
        checkpoint.validate().then_some(checkpoint)
    }
    pub fn validate(&self) -> bool {
        self.request_index < 1000
            && hex(&self.request_hash)
            && text(&self.workspace, 4096)
            && Path::new(&self.workspace).is_absolute()
            && !Path::new(&self.workspace)
                .components()
                .any(|c| matches!(c, Component::ParentDir))
            && self.project.as_ref().is_none_or(|p| {
                !p.is_empty()
                    && p.chars().count() < 256
                    && text(p, 1024)
                    && !matches!(p.as_str(), "." | "..")
                    && !p.eq_ignore_ascii_case(".atomic-trash")
                    && !p.ends_with(['.', ' '])
                    && !p.chars().any(|c| "\\/:<>\"|?*".contains(c))
            })
            && text(&self.phase, 256)
            && self.steps <= 10000
            && self.calls <= 10000
            && self.evidence.len() <= 32
            && self.evidence.iter().all(TaskEvidence::validate)
            && self.inflight.as_ref().is_none_or(TaskEvidence::validate)
    }
    pub fn bound_to(&self, config: &Config, dialog: &Dialog) -> bool {
        self.validate()
            && self.workspace == config.workspace
            && self.project == dialog.project
            && origin(dialog) == Some(self.request_index)
            && dialog
                .messages
                .get(self.request_index)
                .is_some_and(|m| m.role == "user" && hash(&m.content) == self.request_hash)
    }
    pub fn safe_summary(&self) -> String {
        let status = match self.status {
            TaskStatus::Running => "В работе",
            TaskStatus::Paused => "Приостановлена",
            TaskStatus::Blocked => "Нужны данные",
            TaskStatus::Review => "Требуется проверка",
            TaskStatus::Cancelled => "Отменена",
        };
        format!(
            "{} · шагов {} · вызовов {} · записей {}. Состояние требует свежей проверки.",
            status,
            self.steps.min(10000),
            self.calls.min(10000),
            self.evidence.len().min(32)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::Message;
    #[test]
    fn existing_unicode_project_names_remain_compatible() {
        let mut c = Config::default();
        c.workspace = std::env::temp_dir()
            .join("candy-projects")
            .to_string_lossy()
            .into();
        let mut d = Dialog::default();
        d.project = Some("Я".repeat(200));
        d.messages.push(Message {
            role: "user".into(),
            content: "Проверь локальный проект".into(),
        });
        let checkpoint = TaskCheckpoint::new(&c, &d).unwrap();
        assert!(checkpoint.bound_to(&c, &d));
        for invalid in [
            "Я".repeat(256),
            ".".into(),
            "..".into(),
            "проект.".into(),
            "проект ".into(),
            "проект/иной".into(),
        ] {
            d.project = Some(invalid);
            assert!(TaskCheckpoint::new(&c, &d).is_none());
        }
    }
    #[test]
    fn binding_is_exact_and_continuation_does_not_change_origin() {
        let mut c = Config::default();
        c.workspace = std::env::temp_dir()
            .join("candy-projects")
            .to_string_lossy()
            .into();
        let mut d = Dialog::default();
        d.messages.push(Message {
            role: "user".into(),
            content: "Создай локальный документ".into(),
        });
        let t = TaskCheckpoint::new(&c, &d).unwrap();
        d.messages.push(Message {
            role: "assistant".into(),
            content: "Обещание не является доказательством".into(),
        });
        d.messages.push(Message {
            role: "user".into(),
            content: "продолжай".into(),
        });
        assert!(t.bound_to(&c, &d));
        d.messages[0].content.push('!');
        assert!(!t.bound_to(&c, &d));
        d.messages[0].content.pop();
        d.project = Some("other".into());
        assert!(!t.bound_to(&c, &d));
        d.project = None;
        c.workspace.push_str("-other");
        assert!(!t.bound_to(&c, &d));
    }
    #[test]
    fn bounds_and_unknown_payloads_fail_closed() {
        let v = serde_json::json!({"tool":"filesystem","action":"read","target":"file.md","state":"observed","detail":"metadata","sha256":null,"args":{"content":"must not persist"}});
        assert!(serde_json::from_value::<TaskEvidence>(v).is_err());
        assert!(!is_continuation("продолжай и удали файл"));
    }
    #[test]
    fn public_url_metadata_has_no_credentials_or_query() {
        let mut e = TaskEvidence {
            tool: "read_public_page".into(),
            action: "read".into(),
            target: "https://example.invalid/docs".into(),
            state: "observed".into(),
            detail: "HTTP metadata".into(),
            sha256: None,
            receipt: None,
        };
        assert!(e.validate());
        e.target = "https://example.invalid/docs?token=private".into();
        assert!(!e.validate());
        e.target = "https://user:secret@example.invalid/docs".into();
        assert!(!e.validate());
        e.tool = "filesystem".into();
        e.target = "../outside".into();
        assert!(!e.validate());
    }
    #[test]
    fn direct_state_decode_discards_malformed_task_metadata() {
        let v = serde_json::json!({"tasks":{"chat":{"status":"unknown"}}});
        let state: crate::types::State = serde_json::from_value(v).unwrap();
        assert!(state.tasks.is_empty());
        let state: crate::types::State =
            serde_json::from_value(serde_json::json!({"tasks":null})).unwrap();
        assert!(state.tasks.is_empty());
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    fn evidence() -> serde_json::Value { serde_json::json!({"tool":"filesystem","action":"read","target":"file.md","state":"observed","detail":"metadata","sha256":null}) }
    #[test]
    fn legacy_evidence_has_no_synthetic_receipt_and_roundtrips_without_new_fields() {
        let raw=evidence();let e:TaskEvidence=serde_json::from_value(raw.clone()).unwrap();
        assert!(e.receipt.is_none());assert!(e.validate());
        assert!(serde_json::to_value(e).unwrap().get("receipt").is_none());
    }
    #[test]
    fn receipts_reject_impossible_timing_cache_and_unknown_enum_without_changing_proof() {
        let mut raw=evidence();
        raw["receipt"]=serde_json::json!({"outcome":"completed","dispatched":true,"cache":"none","duration_ms":12});
        let valid:TaskEvidence=serde_json::from_value(raw.clone()).unwrap();assert!(valid.validate());assert_eq!(valid.state,"observed");assert!(valid.sha256.is_none());
        for receipt in [
            serde_json::json!({"outcome":"completed","dispatched":false,"cache":"same_turn","duration_ms":12}),
            serde_json::json!({"outcome":"completed","dispatched":true,"cache":"same_turn"}),
            serde_json::json!({"outcome":"rejected","dispatched":true,"cache":"none"}),
            serde_json::json!({"outcome":"failed","dispatched":true,"cache":"none","duration_ms":86_400_001})] {
            raw["receipt"]=receipt;assert!(!serde_json::from_value::<TaskEvidence>(raw.clone()).unwrap().validate());
        }
        raw["receipt"]=serde_json::json!({"outcome":"future_green","dispatched":false,"cache":"none"});assert!(serde_json::from_value::<TaskEvidence>(raw).is_err());
    }
    #[test]
    fn receipt_display_distinguishes_cache_rejection_unknown_and_elapsed_without_verified_claim() {
        let mut r=ToolReceipt{outcome:ToolOutcome::Completed,dispatched:true,cache:ToolCache::None,duration_ms:Some(1250)};
        assert!(r.display_summary().contains("1.2 с"));assert!(!r.display_summary().contains("провер"));
        r.dispatched=false;r.duration_ms=None;r.cache=ToolCache::SameTurn;assert!(r.display_summary().contains("из кеша текущего хода"));
        r.cache=ToolCache::None;r.outcome=ToolOutcome::Rejected;assert!(r.display_summary().contains("не запускалось"));
        r.outcome=ToolOutcome::Unknown;assert!(r.display_summary().contains("Результат неизвестен"));
    }
}
