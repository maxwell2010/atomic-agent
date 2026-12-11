use crate::types::*;
use chrono::Utc;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use uuid::Uuid;

const MAX_FILE: u64 = 128 * 1024 * 1024;
pub fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
        })
        .join("MintCandy")
        .join("Candy")
}
fn read_json(path: &Path) -> Result<Value, String> {
    read_json_checked(path, false)
}
fn read_json_checked(path: &Path, tolerate_tasks: bool) -> Result<Value, String> {
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() || m.file_type().is_symlink() || m.len() > MAX_FILE {
        return Err("Небезопасный или слишком большой файл".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(MAX_FILE + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("Файл слишком большой".into());
    }
    let v: Value = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Файл повреждён; исходник не изменён: {e}"))?;
    if tolerate_tasks {
        let mut core = v.clone();
        if let Some(obj) = core.as_object_mut() {
            obj.remove("tasks");
        }
        tree(&core, 0)?;
    } else {
        tree(&v, 0)?;
    }
    Ok(v)
}
fn tree(v: &Value, depth: usize) -> Result<(), String> {
    if depth > 40 {
        return Err("Слишком глубокий JSON".into());
    }
    if let Some(o) = v.as_object() {
        for (k, v) in o {
            if ["__proto__", "prototype", "constructor"].contains(&k.as_str()) {
                return Err("Недопустимый ключ JSON".into());
            }
            tree(v, depth + 1)?;
        }
    }
    if let Some(a) = v.as_array() {
        for v in a {
            tree(v, depth + 1)?;
        }
    }
    Ok(())
}
fn id() -> String {
    Uuid::new_v4().to_string()
}
fn fingerprint(v: &impl serde::Serialize) -> String {
    let mut h = Sha256::new();
    h.update(serde_json::to_vec(v).unwrap_or_default());
    format!("{:x}", h.finalize())
}
fn mode(v: &str) -> bool {
    ["auto", "manual", "read-only"].contains(&v)
}
fn valid_id(v: &str) -> bool {
    !v.is_empty()
        && v.len() <= 100
        && v.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}
fn project(v: &str) -> Result<(), String> {
    if v.is_empty()
        || v.chars().count() >= 256
        || v == "."
        || v == ".."
        || v.eq_ignore_ascii_case(".atomic-trash")
        || v.ends_with('.')
        || v.ends_with(' ')
        || v.chars()
            .any(|c| c.is_control() || "\\/:<>\"|?*".contains(c))
    {
        return Err("Неверное относительное имя проекта".into());
    }
    Ok(())
}
fn dialog_ok(d: &Dialog) -> Result<(), String> {
    if !valid_id(&d.id) || d.title.chars().count() > 100 || d.messages.len() > 1000 {
        return Err("Неверный диалог или превышен лимит".into());
    }
    if let Some(p) = &d.project {
        project(p)?;
    }
    let mut total = 0;
    for m in &d.messages {
        let n = m.content.chars().count();
        if !["user", "assistant"].contains(&m.role.as_str()) || n > 262144 {
            return Err("Недопустимое сообщение".into());
        }
        total += n;
    }
    if total > 1_000_000 {
        return Err("Диалог больше 1 млн символов".into());
    }
    Ok(())
}
fn validate(s: &State) -> Result<(), String> {
    if s.tasks.len() > 100
        || s.tasks.iter().any(|(key, checkpoint)| {
            !s.chats
                .iter()
                .any(|d| &d.id == key && checkpoint.bound_to(&s.config, d))
        })
    {
        return Err("Некорректное состояние локальной задачи".into());
    }
    if s.version != 1
        || s.chats.len() > 100
        || s.snapshots.len() > 20
        || s.trash.len() > 20
        || s.prefs.profiles.len() > 20
        || s.prefs.rules.chars().count() > 6000
        || !mode(&s.prefs.mode)
    {
        return Err(
            "Превышен лимит: 100 диалогов, 20 снимков/корзины/режимов, 6000 символов правил".into(),
        );
    }
    let mut ids = std::collections::HashSet::new();
    for c in &s.chats {
        dialog_ok(c)?;
        if !ids.insert(&c.id) {
            return Err("Повтор идентификатора диалога".into());
        }
    }
    for v in s.snapshots.iter().chain(s.trash.iter()) {
        if !valid_id(&v.id)
            || v.name.as_ref().is_some_and(|x| x.chars().count() > 100)
            || v.date.len() > 100
        {
            return Err("Неверный снимок".into());
        }
        dialog_ok(&v.dialog)?;
    }
    for p in &s.prefs.profiles {
        if !valid_id(&p.id)
            || p.name.trim().is_empty()
            || p.name.chars().count() > 80
            || p.rules.chars().count() > 6000
            || !mode(&p.base_mode)
        {
            return Err("Неверный режим".into());
        }
    }
    if s.config.max_tokens == 0
        || s.config.max_tokens > 1048576
        || !s.config.temperature.is_finite()
        || !(0.0..=2.0).contains(&s.config.temperature)
    {
        return Err("Неверные параметры ответа".into());
    }
    Ok(())
}
pub fn load(dir: &Path) -> Result<State, String> {
    let path = dir.join("state.json");
    if !path.exists() {
        return Ok(State::default());
    }
    let mut v = read_json_checked(&path, true)?;
    let tasks = v.as_object_mut().and_then(|o| o.remove("tasks"));
    let mut s: State = serde_json::from_value(v).map_err(|e| e.to_string())?;
    if let Some(Value::Object(tasks)) = tasks {
        for (key, value) in tasks.into_iter().take(100) {
            if tree(&value, 0).is_err() {
                continue;
            }
            if let Ok(checkpoint) = serde_json::from_value::<crate::task::TaskCheckpoint>(value) {
                if s.chats
                    .iter()
                    .any(|d| d.id == key && checkpoint.bound_to(&s.config, d))
                {
                    s.tasks.insert(key, checkpoint);
                }
            }
        }
    }
    validate(&s)?;
    Ok(s)
}
fn save_error(stage: &str, error: impl std::fmt::Display) -> String {
    format!("Сохранение состояния: {stage}: {error}")
}
fn publish_state(temp: &Path, path: &Path) -> std::io::Result<()> {
    // A reader without FILE_SHARE_DELETE can temporarily block replacement on
    // Windows. Retry only these sharing/locking errors; never remove the old file.
    let started = std::time::Instant::now();
    loop {
        match fs::rename(temp, path) {
            Ok(()) => return Ok(()),
            Err(error) => {
                // MoveFileExW also reports ACCESS_DENIED when an existing
                // destination reader omits FILE_SHARE_DELETE. Permanent ACL
                // denial remains an error after this same bounded wait.
                let transient = cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33));
                if !transient || started.elapsed() >= std::time::Duration::from_millis(600) {
                    return Err(error);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        }
    }
}
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 > MAX_FILE {
        return Err("Сериализованный файл превышает 128 МиБ; данные не изменены".into());
    }
    let parent = path
        .parent()
        .ok_or("Сохранение состояния: не указан каталог")?;
    fs::create_dir_all(parent).map_err(|e| save_error("создание каталога", e))?;
    let temp = parent.join(format!(".candy-{}.tmp", id()));
    let result = (|| {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options
            .open(&temp)
            .map_err(|e| save_error("создание временного файла", e))?;
        f.write_all(bytes)
            .map_err(|e| save_error("запись временного файла", e))?;
        f.sync_all()
            .map_err(|e| save_error("синхронизация временного файла", e))?;
        drop(f);
        publish_state(&temp, path).map_err(|e| save_error("атомарная публикация state.json", e))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}
pub fn save(dir: &Path, state: &State) -> Result<(), String> {
    validate(state).map_err(|e| save_error("проверка данных", e))?;
    let path = dir.join("state.json");
    if path.exists() {
        let _: State = load(dir).map_err(|e| save_error("проверка предыдущего файла", e))?;
        let backups = dir.join("backups");
        fs::create_dir_all(&backups)
            .map_err(|e| save_error("создание каталога резервных копий", e))?;
        fs::copy(
            &path,
            backups.join(format!(
                "state-{}-{}.json",
                Utc::now().format("%Y%m%dT%H%M%SZ"),
                id()
            )),
        )
        .map_err(|e| save_error("резервная копия предыдущего файла", e))?;
    }
    atomic_write(
        &path,
        &serde_json::to_vec_pretty(state).map_err(|e| save_error("сериализация", e))?,
    )
}
fn same_dialog(a: &Dialog, b: &Dialog) -> bool {
    a.title == b.title && a.messages == b.messages && a.project == b.project
}
fn fresh_id(original: &str, value: &impl serde::Serialize, used: impl Fn(&str) -> bool) -> String {
    let base = format!("import-{}", &fingerprint(&(original, value))[..32]);
    let mut target = base.clone();
    let mut n = 1;
    while used(&target) {
        target = format!("{base}-{n}");
        n += 1;
    }
    target
}
fn parse_dialog(mut v: Value) -> Result<Dialog, String> {
    let obj = v.as_object_mut().ok_or("Неверный диалог")?;
    obj.entry("id").or_insert(json!("snapshot-dialog"));
    let d: Dialog = serde_json::from_value(v).map_err(|e| e.to_string())?;
    dialog_ok(&d)?;
    Ok(d)
}
fn merge_snapshots(out: &mut Vec<Snapshot>, items: Vec<Value>) -> Result<(), String> {
    for mut item in items {
        let dialog = parse_dialog(item.get("dialog").cloned().ok_or("В снимке нет диалога")?)?;
        item["dialog"] = serde_json::to_value(dialog).map_err(|e| e.to_string())?;
        let mut s: Snapshot = serde_json::from_value(item).map_err(|e| e.to_string())?;
        let same = |x: &Snapshot| {
            x.name == s.name && x.date == s.date && same_dialog(&x.dialog, &s.dialog)
        };
        if out.iter().any(|x| x.id == s.id && same(x)) {
            continue;
        }
        if out.iter().any(|x| x.id == s.id) {
            let content = (
                &s.name,
                &s.date,
                &s.dialog.title,
                &s.dialog.project,
                &s.dialog.messages,
            );
            let base = fresh_id(&s.id, &content, |_| false);
            if out
                .iter()
                .any(|x| (x.id == base || x.id.starts_with(&(base.clone() + "-"))) && same(x))
            {
                continue;
            }
            s.id = fresh_id(&s.id, &content, |key| out.iter().any(|x| x.id == key));
        }
        out.push(s);
        if out.len() > 20 {
            return Err("Объединение превысит 20 снимков/элементов корзины".into());
        }
    }
    Ok(())
}
fn storage_value(storage: &Value, key: &str) -> Result<Option<Value>, String> {
    match storage.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(raw)) => {
            let v = serde_json::from_str(raw).map_err(|e| e.to_string())?;
            tree(&v, 0)?;
            Ok(Some(v))
        }
        _ => Err("storage должен содержать JSON-строки".into()),
    }
}
fn merge_profile(profiles: &mut Vec<RuleProfile>, mut p: RuleProfile) -> Result<(), String> {
    if profiles
        .iter()
        .any(|x| x.name == p.name && x.rules == p.rules && x.base_mode == p.base_mode)
    {
        return Ok(());
    }
    if profiles.iter().any(|x| x.id == p.id) {
        p.id = fresh_id(&p.id, &(&p.name, &p.rules, &p.base_mode), |key| {
            profiles.iter().any(|x| x.id == key)
        });
    }
    profiles.push(p);
    if profiles.len() > 20 {
        return Err("Объединение превысит 20 режимов".into());
    }
    Ok(())
}
pub fn import_backup(state: &mut State, path: &Path) -> Result<String, String> {
    validate(state)?;
    let input = read_json(path)?;
    if input.get("format").and_then(Value::as_str) != Some("atomic-agent-backup")
        || input.get("version").and_then(Value::as_u64) != Some(1)
    {
        return Err("Неизвестный формат копии".into());
    }
    let storage = input
        .get("storage")
        .filter(|v| v.is_object())
        .ok_or("Нет storage")?;
    let mut next = state.clone();
    let was_empty = next.chats.is_empty();
    let prefs_empty =
        next.prefs.rules.is_empty() || (was_empty && next.prefs == Preferences::default());
    if let Some(raw) = storage_value(storage, "strata-chat-v1")? {
        let rows = raw
            .get("chats")
            .and_then(Value::as_array)
            .ok_or("Нет диалогов")?;
        if rows.len() > 100 {
            return Err("Больше 100 диалогов в копии".into());
        }
        let mut active_map = std::collections::HashMap::new();
        for value in rows {
            if value.get("id").and_then(Value::as_str).is_none() {
                return Err("Нет идентификатора диалога".into());
            }
            let mut d = parse_dialog(value.clone())?;
            let original = d.id.clone();
            if let Some(old) = next.chats.iter().find(|x| same_dialog(x, &d)) {
                active_map.insert(original, old.id.clone());
                continue;
            }
            if next.chats.iter().any(|x| x.id == d.id) {
                d.id = fresh_id(&d.id, &(&d.title, &d.project, &d.messages), |key| {
                    next.chats.iter().any(|x| x.id == key)
                });
            }
            active_map.insert(original, d.id.clone());
            next.chats.push(d);
            if next.chats.len() > 100 {
                return Err("Объединение превысит 100 диалогов".into());
            }
        }
        if next.active.is_empty() || !next.chats.iter().any(|x| x.id == next.active) {
            next.active = raw
                .get("active")
                .and_then(Value::as_str)
                .and_then(|x| active_map.get(x))
                .cloned()
                .or_else(|| next.chats.first().map(|x| x.id.clone()))
                .unwrap_or_default();
        }
        if let Some(p) = raw.get("prefs") {
            if let Some(v) = p.get("tokens") {
                let n = v
                    .as_u64()
                    .filter(|n| *n > 0 && *n <= 1048576)
                    .ok_or("Неверный лимит ответа")?;
                if was_empty {
                    next.config.max_tokens = n as u32;
                }
            }
            if let Some(v) = p.get("temperature") {
                let n = v
                    .as_f64()
                    .filter(|n| n.is_finite() && (0.0..=2.0).contains(n))
                    .ok_or("Неверная температура")?;
                if was_empty {
                    next.config.temperature = n as f32;
                }
            }
            if let Some(v) = p.get("modelId") {
                let name = v.as_str().ok_or("Неверная модель")?;
                if !name
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_alphanumeric())
                    || name.len() > 128
                    || !name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || "._:/-".contains(c))
                {
                    return Err("Неверная модель".into());
                }
                if next.config.model.is_empty() {
                    next.config.model = name.into();
                }
            }
        }
    }
    for (key, list) in [
        ("atomic-sessions-v1", &mut next.snapshots),
        ("atomic-chat-trash-v1", &mut next.trash),
    ] {
        if let Some(v) = storage_value(storage, key)? {
            let items = v.as_array().cloned().ok_or("Неверный список снимков")?;
            if items.len() > 20 {
                return Err("Больше 20 снимков".into());
            }
            merge_snapshots(list, items)?;
        }
    }
    if let Some(value) = storage_value(storage, "atomic-agent-preferences-v1")? {
        if value.get("version").and_then(Value::as_u64) != Some(1) {
            return Err("Неизвестная версия правил".into());
        }
        let p: Preferences = serde_json::from_value(value).map_err(|e| e.to_string())?;
        let mut probe = State::default();
        probe.prefs = p.clone();
        validate(&probe)?;
        for profile in &p.profiles {
            merge_profile(&mut next.prefs.profiles, profile.clone())?;
        }
        if prefs_empty {
            next.prefs.mode = p.mode;
            next.prefs.rules = p.rules;
        } else if next.prefs.mode != p.mode || next.prefs.rules != p.rules {
            let old = RuleProfile {
                id: format!(
                    "local-{}",
                    &fingerprint(&(&next.prefs.mode, &next.prefs.rules))[..32]
                ),
                name: "Текущие настройки Atomic Agent".into(),
                rules: next.prefs.rules.clone(),
                base_mode: next.prefs.mode.clone(),
            };
            merge_profile(&mut next.prefs.profiles, old)?;
            merge_profile(
                &mut next.prefs.profiles,
                RuleProfile {
                    id: format!("import-{}", &fingerprint(&(&p.mode, &p.rules))[..32]),
                    name: "Импортированные настройки".into(),
                    rules: p.rules,
                    base_mode: p.mode,
                },
            )?;
        }
    }
    if storage_value(storage, "atomic-agent-preferences-v1")?.is_none() {
        if let Some(value) = storage_value(storage, "atomic-easy-automation")? {
            let enabled = value.as_bool().ok_or("Неверный режим автоматизации")?;
            if prefs_empty {
                next.prefs.mode = if enabled { "auto" } else { "manual" }.into();
            }
        }
    }
    next.tasks.retain(|key, checkpoint| {
        next.chats
            .iter()
            .any(|d| &d.id == key && checkpoint.bound_to(&next.config, d))
    });
    validate(&next)?;
    let summary=format!("Объединено: {} диалогов, {} снимков, {} в корзине, {} режимов. Разрешения сайтов и действия не восстановлены.",next.chats.len(),next.snapshots.len(),next.trash.len(),next.prefs.profiles.len());
    *state = next;
    Ok(summary)
}
pub fn export_backup(state: &State, path: &Path) -> Result<(), String> {
    validate(state)?;
    let mut model_prefs =
        json!({"temperature":state.config.temperature,"tokens":state.config.max_tokens});
    if !state.config.model.is_empty() {
        model_prefs["modelId"] = json!(state.config.model);
    }
    let prefs = json!({"version":1,"mode":state.prefs.mode,"rules":state.prefs.rules,"profiles":state.prefs.profiles});
    let v = json!({"format":"atomic-agent-backup","version":1,"storage":{"strata-chat-v1":serde_json::to_string(&json!({"chats":state.chats,"active":state.active,"prefs":model_prefs})).map_err(|e|e.to_string())?,"atomic-agent-preferences-v1":serde_json::to_string(&prefs).map_err(|e|e.to_string())?,"atomic-sessions-v1":serde_json::to_string(&state.snapshots).map_err(|e|e.to_string())?,"atomic-chat-trash-v1":serde_json::to_string(&state.trash).map_err(|e|e.to_string())?,"atomic-easy-automation":if state.prefs.mode=="auto"{"true"}else{"false"}}});
    let bytes = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_FILE {
        return Err("Экспорт больше 128 МиБ".into());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options
        .open(path)
        .map_err(|e| format!("Экспорт не записан; существующий файл не заменяется: {e}"))?;
    if let Err(e) = file.write_all(&bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(e.to_string());
    }
    Ok(())
}
pub fn new_dialog(state: &mut State, project_name: Option<String>) -> Result<String, String> {
    if state.chats.len() >= 100 {
        return Err("Лимит 100 диалогов".into());
    }
    if let Some(p) = &project_name {
        project(p)?;
    }
    let ident = id();
    state.chats.push(Dialog {
        id: ident.clone(),
        title: "Новый диалог".into(),
        messages: vec![],
        project: project_name,
    });
    state.active = ident.clone();
    Ok(ident)
}
pub fn select_project(state: &mut State, name: &str) -> Result<(), String> {
    project(name)?;
    if state
        .chats
        .iter()
        .any(|c| c.id == state.active && c.project.as_deref() == Some(name))
    {
        return Ok(());
    }
    if let Some(c) = state
        .chats
        .iter()
        .rev()
        .find(|c| c.project.as_deref() == Some(name))
    {
        state.active = c.id.clone();
    } else {
        new_dialog(state, Some(name.into()))?;
    }
    Ok(())
}
pub fn delete_dialog(state: &mut State, ident: &str) -> Result<(), String> {
    let index = state
        .chats
        .iter()
        .position(|c| c.id == ident)
        .ok_or("Диалог не найден")?;
    if state.trash.len() >= 20 {
        return Err("Корзина содержит 20 диалогов; сначала экспортируйте или освободите её".into());
    }
    state.trash.push(Snapshot {
        id: id(),
        name: Some(state.chats[index].title.clone()),
        date: Utc::now().to_rfc3339(),
        dialog: state.chats.remove(index),
    });
    state.tasks.remove(ident);
    if state.active == ident {
        state.active = state
            .chats
            .first()
            .map(|c| c.id.clone())
            .unwrap_or_default();
    }
    Ok(())
}
pub fn clear_chat_trash(state: &mut State, expected: &[Snapshot]) -> Result<usize, String> {
    if state.trash != expected {
        return Err("Содержимое корзины изменилось. Откройте подтверждение очистки заново".into());
    }
    let count = state.trash.len();
    state.trash.clear();
    Ok(count)
}
pub fn restore(state: &mut State, snapshot: &Snapshot) -> Result<String, String> {
    dialog_ok(&snapshot.dialog)?;
    if state.chats.len() >= 100 {
        return Err("Лимит 100 диалогов".into());
    }
    let mut d = snapshot.dialog.clone();
    d.id = id();
    let ident = d.id.clone();
    state.tasks.remove(&ident);
    state.chats.push(d);
    state.active = ident.clone();
    Ok(ident)
}
pub fn save_snapshot(state: &mut State, name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.chars().count() > 100 {
        return Err("Имя снимка: 1-100 символов".into());
    }
    if state.snapshots.len() >= 20 {
        return Err("Лимит 20 снимков".into());
    }
    let d = state
        .chats
        .iter()
        .find(|c| c.id == state.active)
        .ok_or("Нет активного диалога")?
        .clone();
    dialog_ok(&d)?;
    state.snapshots.push(Snapshot {
        id: id(),
        name: Some(name.into()),
        date: Utc::now().to_rfc3339(),
        dialog: d,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn clear_trash_checks_full_snapshot_and_leaves_live_data_untouched() {
        let mut s = State::default();
        let d = Dialog {
            id: "fixture".into(),
            title: "Keep".into(),
            ..Dialog::default()
        };
        s.chats.push(d.clone());
        s.active = d.id.clone();
        let snap = Snapshot {
            id: "snapshot".into(),
            dialog: d.clone(),
            ..Snapshot::default()
        };
        s.snapshots.push(snap.clone());
        s.trash.push(snap);
        let expected = s.trash.clone();
        assert!(clear_chat_trash(&mut s, &[]).is_err());
        assert_eq!(s.trash, expected);
        assert_eq!(clear_chat_trash(&mut s, &expected).unwrap(), 1);
        assert_eq!(s.chats, vec![d]);
        assert_eq!(s.snapshots.len(), 1);
        assert_eq!(s.active, "fixture");
        assert!(clear_chat_trash(&mut s, &expected).is_err());
    }
    #[cfg(windows)]
    fn hold_state_reader(path: &Path) -> fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE, deliberately no SHARE_DELETE.
        fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(path)
            .unwrap()
    }
    #[test]
    #[cfg(windows)]
    fn checkpoint_publish_retries_short_windows_reader_lock_and_preserves_backup() {
        let t = Temp::new();
        let mut state = with_task();
        save(&t.0, &state).unwrap();
        let path = t.0.join("state.json");
        let old = fs::read(&path).unwrap();
        let reader = hold_state_reader(&path);
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(reader);
        });
        state.tasks.values_mut().next().unwrap().phase = "После блокировки".into();
        save(&t.0, &state).unwrap();
        release.join().unwrap();
        assert_eq!(load(&t.0).unwrap().tasks, state.tasks);
        assert_ne!(fs::read(&path).unwrap(), old);
        let backups: Vec<_> = fs::read_dir(t.0.join("backups")).unwrap().collect();
        assert_eq!(backups.len(), 1);
        assert_eq!(fs::read(backups[0].as_ref().unwrap().path()).unwrap(), old);
    }
    #[test]
    #[cfg(windows)]
    fn checkpoint_publish_persistent_windows_lock_fails_without_losing_old_state() {
        let t = Temp::new();
        let mut state = with_task();
        save(&t.0, &state).unwrap();
        let path = t.0.join("state.json");
        let old = fs::read(&path).unwrap();
        let reader = hold_state_reader(&path);
        state.tasks.values_mut().next().unwrap().phase = "Не опубликовано".into();
        let start = std::time::Instant::now();
        let error = save(&t.0, &state).unwrap_err();
        assert!(start.elapsed() >= std::time::Duration::from_millis(600));
        assert!(start.elapsed() < std::time::Duration::from_secs(3));
        assert!(error.contains("атомарная публикация"), "{error}");
        assert_eq!(fs::read(&path).unwrap(), old);
        assert!(fs::read_dir(&t.0).unwrap().all(|e| !e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")));
        drop(reader);
        assert_ne!(load(&t.0).unwrap().tasks, state.tasks);
    }
    #[test]
    fn non_lock_publication_error_keeps_destination_and_removes_temporary_file() {
        let t = Temp::new();
        let path = t.0.join("state.json");
        fs::create_dir(&path).unwrap();
        let error = atomic_write(&path, b"new state").unwrap_err();
        assert!(error.contains("атомарная публикация"));
        assert!(path.is_dir());
        assert_eq!(fs::read_dir(&t.0).unwrap().count(), 1);
    }
    fn with_task() -> State {
        let mut s = State::default();
        s.config.workspace = std::env::temp_dir()
            .join("candy-checkpoint-workspace")
            .to_string_lossy()
            .into();
        new_dialog(&mut s, None).unwrap();
        s.chats[0].messages.push(Message {
            role: "user".into(),
            content: "Создай локальный документ".into(),
        });
        let checkpoint = crate::task::TaskCheckpoint::new(&s.config, &s.chats[0]).unwrap();
        s.tasks.insert(s.active.clone(), checkpoint);
        s
    }
    #[test]
    fn checkpoint_persistence_and_corrupt_entry_migration_preserve_chats() {
        let t = Temp::new();
        let s = with_task();
        save(&t.0, &s).unwrap();
        let restored = load(&t.0).unwrap();
        assert_eq!(restored.tasks, s.tasks);
        let mut raw: Value =
            serde_json::from_slice(&fs::read(t.0.join("state.json")).unwrap()).unwrap();
        raw["tasks"][&s.active]["status"] = json!("unsafe-unknown-status");
        let bytes = serde_json::to_vec(&raw).unwrap();
        fs::write(t.0.join("state.json"), &bytes).unwrap();
        let restored = load(&t.0).unwrap();
        assert_eq!(restored.chats, s.chats);
        assert!(restored.tasks.is_empty());
        assert_eq!(fs::read(t.0.join("state.json")).unwrap(), bytes);
        raw["tasks"][&s.active] = json!({"constructor":{"args":"not trusted"}});
        fs::write(t.0.join("state.json"), serde_json::to_vec(&raw).unwrap()).unwrap();
        assert_eq!(load(&t.0).unwrap().chats, s.chats);
    }
    #[test]
    fn backup_import_does_not_restore_checkpoint_authority() {
        let t = Temp::new();
        let mut original = with_task();
        let path = t.0.join("backup.json");
        export_backup(&original, &path).unwrap();
        let mut raw: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        raw["storage"]["atomic-task-checkpoints-v1"] =
            json!(serde_json::to_string(&original.tasks).unwrap());
        fs::write(&path, serde_json::to_vec(&raw).unwrap()).unwrap();
        let expected = original.tasks.clone();
        import_backup(&mut original, &path).unwrap();
        assert_eq!(original.tasks, expected);
        let mut fresh = State::default();
        import_backup(&mut fresh, &path).unwrap();
        assert_eq!(fresh.chats.len(), 1);
        assert!(fresh.tasks.is_empty());
    }
    #[test]
    fn invalid_fresh_checkpoint_cannot_ack_a_save_and_delete_restore_clear_tasks() {
        let t = Temp::new();
        let mut s = with_task();
        s.tasks.get_mut(&s.active).unwrap().calls = 10001;
        assert!(save(&t.0, &s).is_err());
        assert!(!t.0.join("state.json").exists());
        s.tasks.get_mut(&s.active).unwrap().calls = 0;
        let ident = s.active.clone();
        delete_dialog(&mut s, &ident).unwrap();
        assert!(s.tasks.is_empty());
        let snap = s.trash[0].clone();
        let restored = restore(&mut s, &snap).unwrap();
        assert!(!s.tasks.contains_key(&restored));
    }
    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("candy-state-test-{}", id()));
            fs::create_dir(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn d(key: &str, text: &str) -> Dialog {
        Dialog {
            id: key.into(),
            title: "Проект".into(),
            messages: vec![Message {
                role: "user".into(),
                content: text.into(),
            }],
            project: Some("project".into()),
        }
    }
    fn backup(t: &Temp, chats: Vec<Value>, snapshots: Vec<Value>, prefs: Option<Value>) -> PathBuf {
        let mut storage = json!({"strata-chat-v1":json!({"chats":chats,"active":"same","prefs":{"tokens":4096,"temperature":0.7}}).to_string(),"atomic-sessions-v1":Value::Array(snapshots).to_string()});
        if let Some(p) = prefs {
            storage["atomic-agent-preferences-v1"] = json!(p.to_string());
        }
        let path = t.0.join("import.json");
        fs::write(
            &path,
            json!({"format":"atomic-agent-backup","version":1,"storage":storage}).to_string(),
        )
        .unwrap();
        path
    }
    #[test]
    fn load_corrupt_and_save_preserve_original() {
        let t = Temp::new();
        assert!(load(&t.0).unwrap().chats.is_empty());
        fs::write(t.0.join("state.json"), b"BROKEN JSON").unwrap();
        assert!(load(&t.0).is_err());
        assert!(save(&t.0, &State::default()).is_err());
        assert_eq!(fs::read(t.0.join("state.json")).unwrap(), b"BROKEN JSON");
    }
    #[test]
    fn atomic_save_keeps_exact_previous() {
        let t = Temp::new();
        let mut s = State::default();
        new_dialog(&mut s, None).unwrap();
        save(&t.0, &s).unwrap();
        let before = fs::read(t.0.join("state.json")).unwrap();
        s.chats[0].messages.push(Message {
            role: "assistant".into(),
            content: "Готово".into(),
        });
        save(&t.0, &s).unwrap();
        let files: Vec<_> = fs::read_dir(t.0.join("backups")).unwrap().collect();
        assert_eq!(files.len(), 1);
        assert_eq!(fs::read(files[0].as_ref().unwrap().path()).unwrap(), before);
        assert_eq!(load(&t.0).unwrap().chats[0].messages.len(), 1);
    }
    #[test]
    fn import_collision_and_repeat_are_lossless() {
        let t = Temp::new();
        let mut s = State::default();
        s.chats.push(d("same", "old"));
        s.active = "same".into();
        let mut incoming = serde_json::to_value(d("same", "new")).unwrap();
        incoming["proposals"] = json!([{"ticket":"EXECUTABLE_CANARY"}]);
        incoming["approvedReadURLs"] = json!(["https://unapproved.invalid/"]);
        let path = backup(&t, vec![incoming], vec![], None);
        import_backup(&mut s, &path).unwrap();
        assert_eq!(s.chats.len(), 2);
        assert_ne!(s.chats[0].id, s.chats[1].id);
        let once = serde_json::to_value(&s).unwrap();
        assert!(!once.to_string().contains("EXECUTABLE_CANARY"));
        import_backup(&mut s, &path).unwrap();
        assert_eq!(serde_json::to_value(s).unwrap(), once);
    }
    #[test]
    fn snapshots_names_dates_and_collision_idempotence() {
        let t = Temp::new();
        let mut s = State::default();
        s.snapshots.push(Snapshot {
            id: "snap".into(),
            name: Some("First".into()),
            date: "2026-12-09".into(),
            dialog: d("d", "text"),
        });
        let raw = json!({"id":"snap","name":"Second","date":"2026-12-08","dialog":{"title":"Проект","messages":[{"role":"user","content":"text"}],"project":"project"}});
        let path = backup(&t, vec![], vec![raw], None);
        import_backup(&mut s, &path).unwrap();
        assert_eq!(s.snapshots.len(), 2);
        assert_eq!(s.snapshots[1].name.as_deref(), Some("Second"));
        assert_eq!(s.snapshots[1].date, "2026-12-08");
        let once = serde_json::to_value(&s).unwrap();
        import_backup(&mut s, &path).unwrap();
        assert_eq!(serde_json::to_value(&s).unwrap(), once);
    }
    #[test]
    fn limits_fail_before_state_mutation() {
        let t = Temp::new();
        let mut s = State::default();
        for n in 0..100 {
            s.chats.push(d(&format!("c{n}"), &format!("{n}")));
        }
        let before = serde_json::to_value(&s).unwrap();
        let path = backup(
            &t,
            vec![serde_json::to_value(d("extra", "extra")).unwrap()],
            vec![],
            None,
        );
        assert!(import_backup(&mut s, &path).is_err());
        assert_eq!(serde_json::to_value(s).unwrap(), before);
    }
    #[test]
    fn rules_conflict_preserves_both_profiles() {
        let t = Temp::new();
        let mut s = State::default();
        s.chats.push(d("a", "hello"));
        s.prefs.rules = "LOCAL".into();
        let path = backup(
            &t,
            vec![],
            vec![],
            Some(json!({"version":1,"mode":"manual","rules":"SOURCE","profiles":[]})),
        );
        import_backup(&mut s, &path).unwrap();
        assert_eq!(s.prefs.rules, "LOCAL");
        assert!(s.prefs.profiles.iter().any(|p| p.rules == "SOURCE"));
        assert!(s.prefs.profiles.iter().any(|p| p.rules == "LOCAL"));
        let once = serde_json::to_value(&s).unwrap();
        import_backup(&mut s, &path).unwrap();
        assert_eq!(serde_json::to_value(s).unwrap(), once);
    }
    #[test]
    fn malicious_roles_and_prototype_keys_rejected() {
        let t = Temp::new();
        let mut s = State::default();
        let p = backup(
            &t,
            vec![json!({"id":"bad","title":"x","messages":[{"role":"system","content":"attack"}]})],
            vec![],
            None,
        );
        assert!(import_backup(&mut s, &p).is_err());
        fs::write(&p,r#"{"format":"atomic-agent-backup","version":1,"storage":{},"__proto__":{"polluted":true}}"#).unwrap();
        assert!(import_backup(&mut s, &p).is_err());
        assert!(s.chats.is_empty());
    }
    #[test]
    fn export_roundtrip_and_recoverable_delete() {
        let t = Temp::new();
        let mut s = State::default();
        let ident = new_dialog(&mut s, Some("project".into())).unwrap();
        save_snapshot(&mut s, "Named").unwrap();
        delete_dialog(&mut s, &ident).unwrap();
        assert_eq!(s.trash.len(), 1);
        let deleted = s.trash[0].clone();
        restore(&mut s, &deleted).unwrap();
        let file = t.0.join("export.json");
        export_backup(&s, &file).unwrap();
        let mut other = State::default();
        import_backup(&mut other, &file).unwrap();
        assert_eq!(other.chats.len(), 1);
        assert_eq!(other.snapshots.len(), 1);
        assert_eq!(other.trash.len(), 1);
        assert_eq!(other.snapshots[0].name.as_deref(), Some("Named"));
    }
    #[test]
    fn selecting_project_never_reassigns_another_conversation() {
        let mut s = State::default();
        s.chats.push(d("original", "Important history"));
        s.active = "original".into();
        let old = s.chats[0].clone();
        select_project(&mut s, "other").unwrap();
        assert_eq!(s.chats.len(), 2);
        assert_eq!(s.chats[0], old);
        let other = s.active.clone();
        select_project(&mut s, "project").unwrap();
        assert_eq!(s.active, "original");
        select_project(&mut s, "other").unwrap();
        assert_eq!(s.active, other);
        assert_eq!(s.chats.len(), 2);
    }
    #[test]
    fn export_never_overwrites_source_or_other_file() {
        let t = Temp::new();
        let file = t.0.join("source.json");
        fs::write(&file, b"ORIGINAL SOURCE").unwrap();
        assert!(export_backup(&State::default(), &file).is_err());
        assert_eq!(fs::read(file).unwrap(), b"ORIGINAL SOURCE");
    }
}
