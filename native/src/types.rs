use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub role: String,
    pub content: String,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Dialog {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub messages: Vec<Message>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub date: String,
    pub dialog: Dialog,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RuleProfile {
    pub id: String,
    pub name: String,
    pub rules: String,
    #[serde(rename = "baseMode")]
    pub base_mode: String,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Preferences {
    pub mode: String,
    pub rules: String,
    #[serde(default)]
    pub profiles: Vec<RuleProfile>,
}
impl Default for Preferences {
    fn default() -> Self {
        Self{mode:"auto".into(),rules:"Отвечай по-русски. Проверяй результаты инструментами и не выдавай предположения за факты.".into(),profiles:vec![]}
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(default)]
    pub setup_complete: bool,
    pub provider: String,
    pub gateway: String,
    pub model: String,
    pub workspace: String,
    pub max_tokens: u32,
    pub temperature: f32,
    pub auto_updates: bool,
    pub auto_start_local: bool,
    pub api_key_file: String,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            setup_complete: false,
            provider: String::new(),
            gateway: String::new(),
            model: String::new(),
            workspace: String::new(),
            max_tokens: 2048,
            temperature: 0.7,
            auto_updates: true,
            auto_start_local: true,
            api_key_file: String::new(),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(default, deserialize_with = "crate::task::deserialize_checkpoints")]
    pub tasks: std::collections::BTreeMap<String, crate::task::TaskCheckpoint>,
    pub version: u32,
    pub chats: Vec<Dialog>,
    pub active: String,
    pub snapshots: Vec<Snapshot>,
    pub trash: Vec<Snapshot>,
    pub prefs: Preferences,
    pub config: Config,
    pub theme: String,
}
impl Default for State {
    fn default() -> Self {
        Self {
            version: 1,
            tasks: std::collections::BTreeMap::new(),
            chats: vec![],
            active: String::new(),
            snapshots: vec![],
            trash: vec![],
            prefs: Preferences::default(),
            config: Config::default(),
            theme: "dark".into(),
        }
    }
}
