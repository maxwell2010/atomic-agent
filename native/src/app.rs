use crate::{
    api, local_runtime, services, state,
    task::{self, TaskCheckpoint, TaskStatus},
    types::*,
    ui_theme::{self, Icon},
    updater, workspace,
};
use eframe::egui::{self, Color32, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
};

fn measured(key: &str, response: egui::Response) -> egui::Response {
    #[cfg(test)]
    response.ctx.data_mut(|d| {
        d.insert_temp(
            egui::Id::new(key),
            response.rect.union(response.interact_rect),
        );
        d.insert_temp(
            egui::Id::new(format!("{key}/interact")),
            response.interact_rect,
        );
    });
    #[cfg(not(test))]
    let _ = key;
    response
}
fn named_button(response: egui::Response, label: &str) -> egui::Response {
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, response.enabled(), label)
    });
    response
}
// Presentation only: an imported assistant message can reproduce these strings.
// No permissions or authenticity decisions are derived from this parsing.
struct EvidenceView<'a> {
    evidence: &'a str,
    note: Option<&'a str>,
    model: &'a str,
    summary: String,
    warning: bool,
}
fn evidence_view(text: &str) -> Option<EvidenceView<'_>> {
    const DELIMITER: &str = "\n\n---\n\n**Ответ модели (может содержать неточности):**\n\n";
    const APP_SUMMARY: &str = "\n\n**Итог приложения**\n\n";
    let application_only = text.split_once(APP_SUMMARY).is_some();
    const NO_TOOLS:&str="**Проверка действий Atomic Agent:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.";
    let (evidence, model) = if let Some(parts) = text.split_once(DELIMITER) {
        parts
    } else if let Some((evidence, _)) = text.split_once(APP_SUMMARY) {
        (evidence, &text[evidence.len() + 2..])
    } else if text.starts_with("**Проверенные файлы Atomic Agent**\n\n") || text.starts_with("**Проверенные файлы Candy**\n\n") {
        let index = text.rfind("\n\n**Журнал инструментов Atomic Agent**\n\n").or_else(|| text.rfind("\n\n**Журнал инструментов Candy**\n\n"))?;
        (&text[index + 2..], &text[..index])
    } else {
        return None;
    };
    let (journal, note) = evidence
        .split_once("\n\n**Сообщение приложения:** ")
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((evidence, None));
    const LEGACY_NO_TOOLS: &str = "**Проверка действий Candy:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.";
    if evidence.starts_with(NO_TOOLS) || evidence.starts_with(LEGACY_NO_TOOLS) {
        let suffix = evidence.strip_prefix(NO_TOOLS).or_else(|| evidence.strip_prefix(LEGACY_NO_TOOLS))?;
        if !suffix.is_empty() && !suffix.starts_with("\n\n**Сообщение приложения:** ")
        {
            return None;
        }
        let warning = application_only || evidence.contains("**Сообщение приложения:**");
        return Some(EvidenceView {
            evidence: journal,
            note,
            model,
            summary: if warning {
                "Без действий · есть предупреждение".into()
            } else {
                "Без действий".into()
            },
            warning,
        });
    }
    let counts = evidence
        .strip_prefix("**Журнал инструментов Atomic Agent**\n\n")
        .or_else(|| evidence.strip_prefix("**Журнал инструментов Candy**\n\n"))?
        .split_once("\n\n")?
        .0;
    let counts = counts.strip_prefix("Подтверждённые изменения файлов: ")?;
    let (files, rest) = counts.split_once(". Завершённые запуски: ")?;
    let (runs, rest) = rest.split_once(". Чтение данных: ")?;
    let (reads, errors) = rest.split_once(". Ошибки/отказы: ")?;
    let parse = |s: &str| s.parse::<usize>().ok().filter(|n| *n <= 64);
    let (files, runs, reads, errors) = (
        parse(files)?,
        parse(runs)?,
        parse(reads)?,
        parse(errors.strip_suffix('.')?)?,
    );
    let has_note = note.is_some();
    let warning = errors > 0 || has_note || application_only;
    let mut summary = format!("Действия · операций: {}", files + runs + reads);
    if errors > 0 {
        summary.push_str(&format!(" · Ошибки: {}", errors));
    } else if has_note {
        summary.push_str(" · есть предупреждение");
    }
    Some(EvidenceView {
        evidence: journal,
        note,
        model,
        summary,
        warning,
    })
}

fn app_note_text(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut out = String::new();
    while let Some(c) = chars.next() {
        if c == '\\'
            && chars
                .peek()
                .is_some_and(|c| "\\`*_{}[]<>()#+-.!|>".contains(*c))
        {
            out.push(chars.next().unwrap());
        } else {
            out.push(c);
        }
    }
    out
}

fn request_checkpoint(
    state: &mut State,
    dialog: &Dialog,
    request: &str,
) -> Option<Option<TaskCheckpoint>> {
    let prior = if task::is_continuation(request) {
        state
            .tasks
            .get(&dialog.id)
            .filter(|t| t.bound_to(&state.config, dialog))
            .cloned()
    } else {
        None
    };
    let initial = prior
        .clone()
        .or_else(|| TaskCheckpoint::new(&state.config, dialog))?;
    state.tasks.insert(dialog.id.clone(), initial);
    Some(prior)
}

#[derive(Clone)]
enum TrashClear {
    Chats(Vec<Snapshot>),
    Projects(String, Vec<(String, String)>),
}

enum Reply {
    Chat(String, Result<api::ChatOutcome, String>),
    Tool(Result<Value, String>),
}
fn saved_preview_payload(root:&str,path:&str)->Result<Value,String>{
    let value=workspace::tool(root,&json!({"action":"read","path":path}))?;
    let content=value["content"].as_str().ok_or("Файл не прочитан как UTF-8")?;
    if content.len()>128*1024{return Err("Для браузера файл должен быть не больше 128 КиБ UTF-8".into());}
    let name=path.rsplit('/').next().ok_or("Нет имени файла")?;
    if name.len()>200{return Err("Имя файла для предпросмотра должно быть не длиннее 200 байт UTF-8".into());}
    let lower=name.to_lowercase();let format=if lower.ends_with(".html")||lower.ends_with(".htm"){"html"}else{"text"};
    let payload=json!({"action":"preview_file","name":name,"format":format,"content":content});
    if serde_json::to_vec(&payload).map_err(|_|"Не удалось подготовить файл")?.len()>256*1024{return Err("Файл превышает размер сообщения браузера после кодирования".into());}Ok(payload)
}
fn displayed_tool_output(value:&Value)->String {
    if value["preview_file"]==true {
        return format!("Локальный предпросмотр: {}\n\n{}",value["name"].as_str().unwrap_or("файл"),value["text"].as_str().unwrap_or("Сохранённый файл открыт в изолированном браузере."));
    }
    let mut display=value.clone();
    if let Some(object)=display.as_object_mut(){object.remove("base64");}
    serde_json::to_string_pretty(&display).unwrap_or_default()
}
fn save_file_buffer(root:&str,path:&str,original:&str,content:&str)->Result<(),String>{
    let current=workspace::tool(root,&json!({"action":"read","path":path}))?;
    if current["content"].as_str()!=Some(original){return Err("Файл изменился на диске. Откройте свежую версию перед сохранением".into());}
    let result=workspace::tool(root,&json!({"action":"write","path":path,"content":content}))?;
    if result["verified"]!=true{return Err("Запись файла не подтверждена".into());}Ok(())
}
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    None,
    Settings,
    Welcome,
    Rules,
    Sessions,
    Files,
    Browser,
    Run,
    About,
}
pub struct CandyApp {
    data: PathBuf,
    gguf: crate::gguf_panel::GgufPanel,
    gguf_origin: Option<Config>,
    state: State,
    draft: String,
    search: String,
    sidebar_open: bool,
    brand_texture: egui::TextureHandle,
    notice: String,
    status: String,
    bootstrap_rx: Option<(String, String, mpsc::Receiver<Result<String, String>>)>,
    models: Vec<String>,
    catalog_rx: Option<mpsc::Receiver<(u64, Config, Result<Vec<String>, String>)>>,
    catalog_generation: u64,
    catalog_source: Option<Config>,
    gateway_rx: Option<mpsc::Receiver<(String, Result<(bool, bool), String>)>>,
    gateway_browser: bool,
    gateway_runner: bool,
    gateway_status: String,
    welcome_connect: bool,
    projects: Vec<String>,
    panel: Panel,
    cache: CommonMarkCache,
    file_diff_cache: Option<(u64, String)>,
    file_link_cache: std::collections::BTreeMap<u64, (std::time::Instant, std::collections::BTreeMap<String, String>)>,
    rx: Option<mpsc::Receiver<Reply>>,
    turn_started: Option<std::time::Instant>,
    stream_rx: Option<mpsc::Receiver<crate::streaming::Update>>,
    stream_dialog: Option<String>,
    stream_text: String,
    stream_failed: bool,
    logs_rx: Option<mpsc::Receiver<String>>,
    checkpoint_rx: Option<(String, mpsc::Receiver<api::TaskUpdate>)>,
    cancel: Arc<AtomicBool>,
    settings: Config,
    profile_name: String,
    session_name: String,
    new_project: String,
    import_path: String,
    file_path: String,
    file_content: String,
    file_loaded: Option<(String,String,String)>,
    file_editing: bool,
    file_markdown: bool,
    file_entries: Vec<Value>,
    file_note: String,
    browser_url: String,
    tool_output: String,
    browser_image: Option<egui::TextureHandle>,
    browser_file_preview: Option<String>,
    run_runtime: String,
    run_entry: String,
    run_task: String,
    logs: Vec<String>,
    confirm_delete: Option<String>,
    confirm_delete_project: Option<(String, String)>,
    confirm_clear_trash: Option<TrashClear>,
    trash_clear_word: String,
    show_snapshot_name: bool,
    update_rx: Option<mpsc::Receiver<Result<String, String>>>,
    last_update: std::time::Instant,
    update_status: String,
    browser_selector: String,
    browser_script: String,
    browser_ticket: Option<String>,
    browser_preview: String,
}
impl CandyApp {
    pub fn new(cc: &eframe::CreationContext<'_>, data: PathBuf, initial: State) -> Self {
        Self::create(&cc.egui_ctx, data, initial, true)
    }
    fn create(ctx: &egui::Context, data: PathBuf, mut initial: State, connect: bool) -> Self {
        configure_theme(ctx);
        ui_theme::install_fonts(ctx);
        if Self::model_configured(&initial.config) {
            initial.config.setup_complete = true;
        }
        let welcome = !initial.config.setup_complete;
        let initial_status = if Self::model_configured(&initial.config) {
            "Проверка модели".into()
        } else {
            "Только файлы · модель не подключена".into()
        };
        let projects = workspace::projects(&initial.config.workspace).unwrap_or_default();
        let settings = initial.config.clone();
        let gguf=crate::gguf_panel::GgufPanel::new(&data);
        let mut app = Self {
            data,
            gguf,
            gguf_origin: None,
            state: initial,
            draft: String::new(),
            search: String::new(),
            sidebar_open: true,
            brand_texture: ctx.load_texture(
                "candy-brand",
                egui::ColorImage::from_rgba_unmultiplied([48, 48], &crate::icon::rgba(48)),
                egui::TextureOptions::LINEAR,
            ),
            notice: String::new(),
            status: initial_status,
            bootstrap_rx: None,
            models: vec![],
            catalog_rx: None,
            catalog_generation: 0,
            catalog_source: None,
            gateway_rx: None,
            gateway_browser: false,
            gateway_runner: false,
            gateway_status: "Подключите локальный шлюз в настройках".into(),
            welcome_connect: false,
            projects,
            panel: if welcome { Panel::Welcome } else { Panel::None },
            cache: CommonMarkCache::default(),
            file_diff_cache: None,
            file_link_cache: Default::default(),
            rx: None,
            turn_started: None,
            stream_rx: None,
            stream_dialog: None,
            stream_text: String::new(),
            stream_failed: false,
            logs_rx: None,
            checkpoint_rx: None,
            cancel: Arc::new(AtomicBool::new(false)),
            settings,
            profile_name: String::new(),
            session_name: String::new(),
            new_project: String::new(),
            import_path: String::new(),
            file_path: ".".into(),
            file_content: String::new(),
            file_loaded: None,
            file_editing: false,
            file_markdown: true,
            file_entries: vec![],
            file_note: String::new(),
            browser_url: "https://example.com/".into(),
            tool_output: String::new(),
            browser_image: None,
            browser_file_preview: None,
            run_runtime: "python".into(),
            run_entry: "main.py".into(),
            run_task: "check".into(),
            logs: vec![],
            confirm_delete: None,
            confirm_delete_project: None,
            confirm_clear_trash: None,
            trash_clear_word: String::new(),
            show_snapshot_name: false,
            update_rx: None,
            last_update: std::time::Instant::now(),
            update_status: String::new(),
            browser_selector: String::new(),
            browser_script: String::new(),
            browser_ticket: None,
            browser_preview: String::new(),
        };
        app.update_rx = None;
        app.last_update = std::time::Instant::now() - std::time::Duration::from_secs(21600);
        app.update_status = "Проверка обновлений при запуске".into();
        if connect {
            if app.state.config.auto_start_local&&app.gguf.matches_configuration(&app.state.config.provider,&app.state.config.model){
                app.gguf_origin=Some(app.state.config.clone());
                app.gguf.auto_check(&app.state.config.provider,&app.state.config.model);
                if !app.gguf.busy(){app.gguf_origin=None;app.refresh_models();}
            } else if app.state.config.auto_start_local
                && Self::model_configured(&app.state.config)
                && local_runtime::configured(&app.data, &app.state.config.provider)
            {
                app.start_local_runtime();
            } else if !app.settings.provider.trim().is_empty() {
                app.refresh_models();
            }
            app.refresh_gateway();
        }
        app
    }
    fn save(&mut self) {
        if let Err(e) = state::save(&self.data, &self.state) {
            self.notice = e;
        }
    }
    fn start_local_runtime(&mut self) {
        if self.bootstrap_rx.is_some()
            || self.gguf.busy()
            || self.rx.is_some()
            || !Self::model_configured(&self.state.config)
        {
            return;
        }
        if self.gguf.has_saved_lease(){
            self.notice="Сохранён локальный GGUF-профиль. Сначала проверьте или остановите его в настройках; второй движок автоматически не запускается.".into();
            self.status="Нужна проверка локального GGUF".into();
            return;
        }
        let data = self.data.clone();
        let provider = self.state.config.provider.clone();
        let model = self.state.config.model.clone();
        if !local_runtime::configured(&data, &provider) {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.bootstrap_rx = Some((provider.clone(), model.clone(), rx));
        self.status =
            "Запускаю локальный сервер модели; загрузка может занять несколько минут".into();
        thread::spawn(move || {
            let _ = tx.send(local_runtime::start(&data, &provider, &model));
        });
    }
    fn active(&self) -> Option<&Dialog> {
        self.state.chats.iter().find(|c| c.id == self.state.active)
    }
    fn project(&self) -> Option<String> {
        self.active().and_then(|c| c.project.clone())
    }
    fn model_configured(c: &Config) -> bool {
        !c.model.is_empty()
            && c.model.len() <= 128
            && c.model.as_bytes()[0].is_ascii_alphanumeric()
            && c.model
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
            && !c.provider.chars().any(char::is_control)
            && reqwest::Url::parse(&c.provider).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https")
                    && u.host_str().is_some()
                    && u.username().is_empty()
                    && u.password().is_none()
                    && u.query().is_none()
                    && u.fragment().is_none()
            })
    }
    fn same_catalog(a: &Config, b: &Config) -> bool {
        a.provider == b.provider && a.api_key_file == b.api_key_file
    }
    fn refresh_models(&mut self) {
        self.catalog_generation = self.catalog_generation.wrapping_add(1);
        let generation = self.catalog_generation;
        let c = self.settings.clone();
        self.models.clear();
        self.catalog_source = None;
        if c.provider.trim().is_empty() {
            self.catalog_rx = None;
            self.notice = "Укажите адрес готового OpenAI-совместимого сервера".into();
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.catalog_rx = Some(rx);
        self.status = "Проверка сервера модели (до 8 секунд)".into();
        thread::spawn(move || {
            let result = api::models(&c);
            let _ = tx.send((generation, c, result));
        });
    }
    fn accept_catalog(&mut self, generation: u64, c: Config, result: Result<Vec<String>, String>) {
        if generation != self.catalog_generation || !Self::same_catalog(&c, &self.settings) {
            return;
        }
        match result {
            Ok(models) => {
                self.catalog_source = Some(c);
                self.models = models;
                if !self.models.contains(&self.settings.model) {
                    self.settings.model = self.models.first().cloned().unwrap_or_default();
                }
                self.status = if self.models.is_empty() {
                    "Сервер не вернул модели".into()
                } else {
                    "Список моделей получен".into()
                };
            }
            Err(e) => {
                self.status = "Сервер модели недоступен".into();
                self.notice = e;
            }
        }
    }
    fn catalog_matches(&self, c: &Config) -> bool {
        self.catalog_source
            .as_ref()
            .is_some_and(|source| Self::same_catalog(source, c))
    }
    fn refresh_gateway(&mut self) {
        self.gateway_browser = false;
        self.gateway_runner = false;
        let cfg = self.state.config.clone();
        if cfg.gateway.trim().is_empty() {
            self.gateway_rx = None;
            self.gateway_status = "Подключите локальный шлюз в настройках".into();
            return;
        }
        self.gateway_status = "Проверка возможностей локального шлюза".into();
        let (tx, rx) = mpsc::channel();
        self.gateway_rx = Some(rx);
        thread::spawn(move || {
            let result = api::gateway_capabilities(&cfg);
            let _ = tx.send((cfg.gateway, result));
        });
    }
    fn persist_config(&mut self, config: Config) -> bool {
        let mut next = self.state.clone();
        next.config = config;
        let dialogs = &next.chats;
        next.tasks.retain(|id, checkpoint| {
            dialogs
                .iter()
                .find(|d| &d.id == id)
                .is_some_and(|d| checkpoint.bound_to(&next.config, d))
        });
        match state::save(&self.data, &next) {
            Ok(()) => {
                self.state = next;
                self.settings = self.state.config.clone();
                true
            }
            Err(e) => {
                self.notice = e;
                false
            }
        }
    }
    fn choose_files_only(&mut self) {
        let mut config = self.state.config.clone();
        config.setup_complete = true;
        if self.persist_config(config) {
            self.panel = Panel::None;
            self.status = "Только файлы · модель не подключена".into();
            self.notice =
                "Файлы и сессии доступны. Сервер модели можно подключить позже в настройках".into();
        }
    }
    fn persist_checkpoint(&mut self, id: &str, checkpoint: TaskCheckpoint) -> Result<(), String> {
        let Some(dialog) = self.state.chats.iter().find(|c| c.id == id) else {
            self.cancel.store(true, Ordering::Relaxed);
            let error = "Исходный чат задачи отсутствует; сохранение остановлено".to_owned();
            self.notice = error.clone();
            return Err(error);
        };
        if !checkpoint.bound_to(&self.state.config, dialog) {
            self.cancel.store(true, Ordering::Relaxed);
            self.notice = "Контекст задачи изменился. Продолжение остановлено; выберите исходный проект или задайте новую цель".into();
            return Err(self.notice.clone());
        }
        let mut next = self.state.clone();
        next.tasks.insert(id.to_owned(), checkpoint);
        match state::save(&self.data, &next) {
            Ok(()) => {
                self.state = next;
                Ok(())
            }
            Err(error) => {
                self.cancel.store(true, Ordering::Relaxed);
                self.notice = format!("Не удалось сохранить контрольную точку. Выполнение остановлено; проверьте доступ и свободное место перед продолжением. {error}");
                Err(error)
            }
        }
    }
    fn receive_checkpoints(&mut self) {
        let updates: Vec<_> = self
            .checkpoint_rx
            .as_ref()
            .map(|(id, rx)| rx.try_iter().map(|t| (id.clone(), t)).collect())
            .unwrap_or_default();
        for (id, update) in updates {
            let saved = self.persist_checkpoint(&id, update.task);
            let failed = saved.is_err();
            let _ = update.ack.send(saved);
            if failed {
                break;
            }
        }
    }
    fn request_stop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
        self.status = "Остановка запрошена; ожидаю текущую операцию".into();
    }
    fn live_task_visible(&self) -> bool {
        self.rx.is_some()
            && self
                .checkpoint_rx
                .as_ref()
                .is_some_and(|(id, _)| id == &self.state.active)
            && self.active().is_some_and(|dialog| {
                self.state
                    .tasks
                    .get(&dialog.id)
                    .is_some_and(|task| task.bound_to(&self.state.config, dialog))
            })
    }
    fn header_connection_status(&self) -> Option<&str> {
        if !Self::model_configured(&self.state.config) {
            Some("Модель не подключена")
        } else if ["Сервер модели недоступен", "Сервер не вернул модели"]
            .contains(&self.status.as_str())
        {
            Some(&self.status)
        } else {
            None
        }
    }
    fn running_task_banner(&mut self, ui: &mut egui::Ui) {
        if let Some(started) = self.turn_started.filter(|_| self.rx.is_some()) {
            ui.label(RichText::new(format!("Задача выполняется: {} с", started.elapsed().as_secs())).small().weak());
        }
        let running = self
            .checkpoint_rx
            .as_ref()
            .filter(|(id, _)| self.rx.is_some() && *id != self.state.active)
            .and_then(|(id, _)| self.state.chats.iter().find(|c| c.id == *id))
            .cloned();
        if let Some(dialog) = running {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Label::new(format!(
                        "Выполняется задача в проекте {}",
                        dialog
                            .project
                            .as_deref()
                            .unwrap_or("без выбранного проекта")
                    ))
                    .wrap(),
                );
                if measured("running-task-return", ui.button("Вернуться к задаче")).clicked()
                {
                    self.state.active = dialog.id;
                    self.save();
                }
            });
        }
        if self.notice.contains("сохранить контрольную точку")
            || self.notice.contains("Сохранение состояния:")
        {
            egui::Frame::new()
                .fill(Color32::from_rgb(62, 40, 30))
                .inner_margin(8)
                .corner_radius(8)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("checkpoint-save-error")
                        .max_height(90.0)
                        .show(ui, |ui| {
                            measured(
                                "checkpoint-save-error",
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&self.notice)
                                            .color(Color32::from_rgb(255, 202, 151)),
                                    )
                                    .wrap(),
                                ),
                            );
                        });
                });
        }
    }
    fn continue_task(&mut self) {
        if self.rx.is_some() {
            return;
        }
        let Some(dialog) = self.active() else {
            return;
        };
        let Some(checkpoint) = self.state.tasks.get(&dialog.id) else {
            return;
        };
        if !checkpoint.bound_to(&self.state.config, dialog) {
            self.notice =
                "Папка или исходная цель изменились. Возобновление этого контекста недоступно"
                    .into();
            return;
        }
        if !self.draft.trim().is_empty() {
            self.notice =
                "Черновик сохранён. Отправьте его или очистите перед продолжением прежней задачи"
                    .into();
            return;
        }
        self.draft = "Продолжай по задаче".into();
        self.submit();
    }
    fn open_task_document(
        &mut self,
        dialog_id: &str,
        path: &str,
        expected_hash: &str,
    ) -> Result<(), String> {
        let dialog = self
            .state
            .chats
            .iter()
            .find(|dialog| dialog.id == dialog_id)
            .ok_or("Чат задачи не найден")?;
        let checkpoint = self
            .state
            .tasks
            .get(dialog_id)
            .filter(|task| task.bound_to(&self.state.config, dialog))
            .ok_or("Контекст документа изменился; выберите исходную задачу")?;
        if dialog
            .project
            .as_ref()
            .is_some_and(|project| !path.starts_with(&format!("{project}/")))
            || !checkpoint.evidence.iter().any(|e| {
                e.tool == "filesystem"
                    && e.action == "write"
                    && e.state == "verified"
                    && e.target == path
                    && e.sha256.as_deref() == Some(expected_hash)
            })
        {
            return Err("Нет связанной подтверждённой записи этого документа".into());
        }
        let result = workspace::tool(
            &self.state.config.workspace,
            &json!({"action":"read","path":path}),
        )?;
        let content = result["content"].as_str().ok_or("Документ не прочитан")?;
        if format!("{:x}", Sha256::digest(content.as_bytes())) != expected_hash {
            return Err("Документ изменился после подтверждения. Откройте его через файлы проекта для проверки".into());
        }
        if self.file_dirty(){return Err("Сначала сохраните или отмените текущую правку файла".into());}
        self.file_path = path.into();
        self.file_content = content.into();
        self.file_loaded=Some((self.state.config.workspace.clone(),path.into(),content.into()));
        self.file_editing=false;
        self.file_markdown=true;
        self.file_note = "Документ свежепрочитан; SHA256 совпал с записью задачи".into();
        self.panel = Panel::Files;
        Ok(())
    }
    fn task_panel(&mut self, ui: &mut egui::Ui) {
        let Some(dialog) = self.active().cloned() else {
            return;
        };
        let Some(checkpoint) = self.state.tasks.get(&dialog.id).cloned() else {
            return;
        };
        let bound = checkpoint.bound_to(&self.state.config, &dialog);
        let running = self.rx.is_some()
            && self
                .checkpoint_rx
                .as_ref()
                .is_some_and(|(id, _)| id == &dialog.id);
        let label = match checkpoint.status {
            TaskStatus::Running if running => "Выполняется",
            TaskStatus::Running => "Прервана перезапуском",
            TaskStatus::Paused => "Приостановлена",
            TaskStatus::Blocked => "Нужно исправить причину",
            TaskStatus::Review => "Результат для проверки",
            TaskStatus::Cancelled => "Остановлена пользователем",
        };
        ui.horizontal_wrapped(|ui| {
            measured("task-status", ui.label(
                RichText::new(format!("Задача · {label}"))
                    .small()
                    .color(Color32::from_rgb(211, 173, 124)),
            ));
            let resumable = !matches!(checkpoint.status, TaskStatus::Review);
            if resumable
                && measured(
                    "task-continue",
                    ui.add_enabled(self.rx.is_none() && bound, egui::Button::new("Продолжить")),
                )
                .clicked()
            {
                self.continue_task();
            }
        });
        if !bound {
            ui.add(egui::Label::new("Контекст папки или исходной цели изменился. Старые подтверждения не дают разрешения на действия").wrap());
        }
        if !checkpoint.phase.is_empty()
            && !dialog.messages.last().is_some_and(|m| m.role == "assistant" && m.content.contains(&checkpoint.phase))
            && matches!(
                checkpoint.status,
                TaskStatus::Blocked | TaskStatus::Paused | TaskStatus::Cancelled
            )
        {
            ui.add(egui::Label::new(&checkpoint.phase).wrap());
        }
        if let Some(inflight) = &checkpoint.inflight {
            let current = if running && self.cancel.load(Ordering::Relaxed) {
                "Остановка запрошена; ожидаю текущую операцию".into()
            } else if running {
                task_action_line(inflight)
            } else {
                format!("Результат операции неизвестен: {}. Нужна свежая проверка; автоматический повтор запрещён",inflight.target)
            };
            ui.add(
                egui::Label::new(RichText::new(&current).color(Color32::from_rgb(239, 185, 112)))
                    .truncate(),
            )
            .on_hover_text(current);
        }
        let mut recent: Vec<_> = checkpoint
            .evidence
            .iter()
            .rev()
            .filter(|e| e.state != "pending")
            .take(2)
            .collect();
        recent.reverse();
        for evidence in recent {
            let line = match &evidence.receipt { Some(receipt)=>format!("{} · {}",task_action_line(evidence),receipt.display_summary()),None=>task_action_line(evidence) };
            ui.add(
                egui::Label::new(RichText::new(&line).small().color(
                    if evidence.state == "error" {
                        Color32::from_rgb(239, 185, 112)
                    } else {
                        ui_theme::MUTED
                    },
                ))
                .truncate(),
            )
            .on_hover_text(line);
        }
        if checkpoint.status == TaskStatus::Review && bound {
            if let Some(document) = checkpoint.evidence.iter().rev().find(|e| {
                e.tool == "filesystem"
                    && e.action == "write"
                    && e.state == "verified"
                    && e.sha256.is_some()
                    && crate::file_links::extract(&self.state.config.workspace, dialog.project.as_deref(), &e.target).contains_key(&e.target)
                    && (e.target.to_lowercase().ends_with(".md")
                        || e.target.to_lowercase().ends_with(".txt"))
            }) {
                if measured(
                    "task-open-document",
                    ui.add_sized(
                        [ui.available_width(), 40.0],
                        egui::Button::new(format!("Открыть {}", document.target)).truncate(),
                    ),
                )
                .on_hover_text(&document.target)
                .clicked()
                {
                    if let Err(error) = self.open_task_document(
                        &dialog.id,
                        &document.target,
                        document.sha256.as_deref().unwrap(),
                    ) {
                        self.notice = error;
                    }
                }
            }
        }
        egui::CollapsingHeader::new("Цель и подтверждения задачи").id_salt((&dialog.id,"task-checkpoint")).default_open(false).show(ui,|ui| {
            egui::ScrollArea::vertical().id_salt((&dialog.id,"task-checkpoint-details")).max_height(180.0).show(ui,|ui| {
                if bound { if let Some(goal)=dialog.messages.get(checkpoint.request_index) { ui.label("Исходный запрос пользователя:"); ui.add(egui::Label::new(&goal.content).wrap()); } }
                ui.add(egui::Label::new(checkpoint.safe_summary()).wrap());
                ui.label("Записи отражают прошлые результаты инструментов. Файлы и разрешения проверяются заново при продолжении.");
                for evidence in &checkpoint.evidence {
                    ui.add(egui::Label::new(format!("{} · {} · {} · {}",evidence.tool,evidence.action,evidence.target,evidence.state)).wrap());
                    if let Some(receipt)=&evidence.receipt { ui.add(egui::Label::new(RichText::new(receipt.display_summary()).small()).wrap()); }
                    if !evidence.detail.is_empty() { ui.add(egui::Label::new(&evidence.detail).wrap()); }
                    if let Some(hash)=&evidence.sha256 { ui.add(egui::Label::new(format!("SHA256: {hash}")).wrap()); }
                }
            });
        });
        ui.separator();
    }
    fn submit(&mut self) {
        if self.bootstrap_rx.is_some()||self.gguf.busy() {
            self.notice =
                "Модель ещё запускается. Черновик сохранён; дождитесь готовности сервера".into();
            return;
        }
        if self.rx.is_some() {
            return;
        }
        if let Some(project) = self.project() {
            match workspace::project_available(&self.state.config.workspace, &project) {
                Ok(()) => (),
                _ => {
                    self.notice = "Папка проекта недоступна или находится в корзине. Восстановите её в разделе «Сессии и корзина» или откройте новый чат без проекта. Текст сохранён".into();
                    return;
                }
            }
        }
        if !Self::model_configured(&self.state.config) {
            self.settings = self.state.config.clone();
            self.welcome_connect = true;
            self.panel = Panel::Welcome;
            self.notice =
                "Подключите готовый сервер модели. Ваш текст сохранён в поле ввода".into();
            return;
        }
        if self.rx.is_some() || self.draft.trim().is_empty() {
            return;
        }
        let mut next = self.state.clone();
        if !next.chats.iter().any(|c| c.id == next.active) {
            if let Err(e) = state::new_dialog(&mut next, None) {
                self.notice = e;
                return;
            }
        }
        let Some(c) = next.chats.iter_mut().find(|c| c.id == next.active) else {
            return;
        };
        let text = self.draft.trim().to_owned();
        if c.messages.is_empty() {
            c.title = text.chars().take(48).collect();
        }
        c.messages.push(Message {
            role: "user".into(),
            content: text,
        });
        let dialog = c.clone();
        let Some(prior) = request_checkpoint(&mut next, &dialog, &self.draft) else {
            self.notice =
                "Не удалось связать задачу с исходным запросом и папкой. Укажите новую цель".into();
            return;
        };
        if let Err(e) = state::save(&self.data, &next) {
            self.notice = e;
            return;
        }
        self.state = next;
        self.draft.clear();
        let cfg = self.state.config.clone();
        let prefs = self.state.prefs.clone();
        let (tx, rx) = mpsc::channel();
        let (log_tx, log_rx) = mpsc::channel();
        let (checkpoint_tx, checkpoint_rx) = mpsc::channel();
        let (stream_tx, stream_rx) = mpsc::channel();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.rx = Some(rx);
        self.logs_rx = Some(log_rx);
        self.turn_started = Some(std::time::Instant::now());
        self.stream_rx = Some(stream_rx);
        self.stream_dialog = Some(dialog.id.clone());
        self.stream_text.clear();
        self.stream_failed = false;
        self.checkpoint_rx = Some((dialog.id.clone(), checkpoint_rx));
        self.logs.clear();
        self.notice.clear();
        thread::spawn(move || {
            let id = dialog.id.clone();
            let result = api::chat_task_streaming(cfg, prefs, dialog, prior, cancel, log_tx, checkpoint_tx, Some(stream_tx));
            let _ = tx.send(Reply::Chat(id, result));
        });
    }
    fn stream_visible(&self) -> bool {
        self.stream_dialog.as_deref() == Some(self.state.active.as_str()) && !self.stream_text.is_empty()
    }
    fn receive_stream(&mut self) {
        if let Some(rx) = &self.stream_rx {
            while let Ok(update) = rx.try_recv() {
                match update {
                    crate::streaming::Update::Start => { self.stream_text.clear(); self.stream_failed = false; }
                    crate::streaming::Update::Text(text) => {
                        if self.stream_text.len().saturating_add(text.len()) <= 16 * 1024 * 1024 {
                            self.stream_text.push_str(&text);
                        }
                    }
                }
            }
        }
    }
    fn accept_gguf_effect(&mut self,effect:crate::gguf_panel::Connection){
        match effect {
            crate::gguf_panel::Connection::Ready{provider,model}=>{
                let unchanged=self.gguf_origin.as_ref().is_some_and(|origin|
                    Self::same_catalog(origin,&self.state.config)&&origin.model==self.state.config.model
                    &&Self::same_catalog(origin,&self.settings)&&origin.model==self.settings.model);
                if !unchanged {self.notice="GGUF готов. Вы изменили подключение во время загрузки, поэтому активная модель не переключалась. Для выбора GGUF нажмите «Возобновить GGUF».".into();return;}
                let mut next=self.state.config.clone();next.provider=provider.clone();next.model=model.clone();next.api_key_file.clear();next.setup_complete=true;
                let draft=self.settings.clone();
                if !self.persist_config(next){self.status="Подключение GGUF не сохранено".into();self.notice=format!("Модель загрузилась, но подключение не сохранено. Предыдущее подключение оставлено. {}",self.notice);return;}
                self.settings=draft;self.settings.provider=provider;self.settings.model=model;self.settings.api_key_file.clear();self.settings.setup_complete=true;
                self.catalog_generation=self.catalog_generation.wrapping_add(1);self.catalog_source=None;self.models.clear();
                self.status="Локальная GGUF-модель готова".into();self.refresh_models();
            },
            crate::gguf_panel::Connection::Stopped{provider,model}=>{
                if self.state.config.provider!=provider||self.state.config.model!=model{return;}
                let draft=self.settings.clone();let matching_draft=Self::same_catalog(&draft,&self.state.config)&&draft.model==model;
                let mut next=self.state.config.clone();next.provider.clear();next.model.clear();
                if !self.persist_config(next){self.status="Модель остановлена; настройки не обновлены".into();return;}
                self.settings=draft;if matching_draft {self.settings.provider.clear();self.settings.model.clear();}
                self.catalog_generation=self.catalog_generation.wrapping_add(1);self.catalog_source=None;self.models.clear();self.status="Локальная GGUF-модель остановлена".into();
            },
        }
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(effect)=self.gguf.poll(&self.data){self.accept_gguf_effect(effect);}
        if self.gguf.busy(){ctx.request_repaint_after(std::time::Duration::from_millis(100));}else{self.gguf_origin=None;}
        self.receive_stream();
        let startup = self
            .bootstrap_rx
            .as_ref()
            .and_then(|(provider, model, rx)| {
                let result = match rx.try_recv() {
                    Ok(result) => Some(result),
                    Err(mpsc::TryRecvError::Empty) => None,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        Some(Err("Запуск модели прерван; повторите в настройках".into()))
                    }
                };
                result.map(|r| (provider.clone(), model.clone(), r))
            });
        if let Some((provider, model, result)) = startup {
            self.bootstrap_rx = None;
            if provider == self.state.config.provider && model == self.state.config.model {
                match result {
                    Ok(_) => {
                        if self.notice == "Модель ещё запускается. Черновик сохранён; дождитесь готовности сервера" {
                            self.notice.clear();
                        }
                        self.status.clear();
                        if self.settings.provider == provider && self.settings.model == model {
                            self.refresh_models();
                        }
                        self.refresh_gateway();
                    }
                    Err(error) => {
                        self.notice = error;
                        self.status = "Сервер модели недоступен".into();
                    }
                }
            }
        }
        if self.bootstrap_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        self.receive_checkpoints();
        if let Some((generation, c, result)) =
            self.catalog_rx.as_ref().and_then(|r| r.try_recv().ok())
        {
            self.catalog_rx = None;
            self.accept_catalog(generation, c, result);
        }
        if let Some((url, result)) = self.gateway_rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.gateway_rx = None;
            if url == self.state.config.gateway {
                match result {
                    Ok((browser, runner)) => {
                        self.gateway_browser = browser;
                        self.gateway_runner = runner;
                        self.gateway_status =
                            "Возможности шлюза проверены; службы проверяются при обращении".into();
                    }
                    Err(e) => self.gateway_status = e,
                }
            }
        }
        if self.catalog_rx.is_some() || self.gateway_rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }

        if let Some(rx) = &self.logs_rx {
            while let Ok(log) = rx.try_recv() {
                self.logs.push(log);
                if self.logs.len() > 100 {
                    self.logs.remove(0);
                }
            }
        }
        let reply = self.rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(reply) = reply {
            self.receive_stream();
            self.stream_rx = None;
            self.rx = None;
            self.turn_started = None;
            self.logs_rx = None;
            match reply {
                Reply::Chat(id, result) => {
                    self.status = if Self::model_configured(&self.state.config) {
                        ""
                    } else {
                        "Модель не подключена"
                    }
                    .into();
                    // The worker has sent its last checkpoint before its terminal reply.
                    self.receive_checkpoints();
                    self.checkpoint_rx = None;
                    match result {
                        Ok(outcome) => {
                            if self.persist_checkpoint(&id, outcome.task).is_err() { self.stream_failed = true; return; }
                            let mut next = self.state.clone();
                            if let Some(c) = next.chats.iter_mut().find(|c| c.id == id) {
                                if !outcome.text.trim().is_empty() {
                                c.messages.push(Message {
                                    role: "assistant".into(),
                                    content: outcome.text,
                                });
                                }
                            }
                            match state::save(&self.data, &next) {
                                Ok(()) => { self.state = next; self.stream_text.clear(); self.stream_dialog = None; }
                                Err(e) => { self.stream_failed = true; self.notice = format!("Контрольная точка сохранена, но ответ сохранить не удалось: {e}"); }
                            }
                        }
                        Err(e) => { self.stream_failed = true; self.notice = format!("Задача остановлена: {e}. Исправьте указанную причину и нажмите «Продолжить»; права инструментов не изменяются"); },
                    }
                    self.projects =
                        workspace::projects(&self.state.config.workspace).unwrap_or_default();
                }
                Reply::Tool(result) => match result {
                    Ok(value) => {
                        if value["preview_file"]==true { self.browser_file_preview=value["name"].as_str().map(str::to_owned);self.browser_url.clear(); }
                        if value.get("message").is_some() {
                            self.refresh_gateway();
                        }
                        if let Some(ticket) = value.get("ticket").and_then(Value::as_str) {
                            self.browser_ticket = Some(ticket.into());
                            self.browser_preview = value
                                .get("preview")
                                .and_then(Value::as_str)
                                .unwrap_or("")
                                .into();
                        } else if value.get("applied").is_some() || value.get("discarded").is_some()
                        {
                            self.browser_ticket = None;
                        }
                        if let (Some(s), Some(mime)) = (
                            value.get("base64").and_then(Value::as_str),
                            value.get("mime").and_then(Value::as_str),
                        ) {
                            use base64::Engine;
                            if matches!(mime, "image/png" | "image/jpeg") {
                                if let Ok(bytes) =
                                    base64::engine::general_purpose::STANDARD.decode(s)
                                {
                                    if bytes.len() < 4 * 1024 * 1024 {
                                        let mut reader =
                                            image::ImageReader::new(std::io::Cursor::new(&bytes))
                                                .with_guessed_format()
                                                .ok();
                                        let decoded = reader.as_mut().map(|r| {
                                            let mut limits = image::Limits::default();
                                            limits.max_image_width = Some(4096);
                                            limits.max_image_height = Some(4096);
                                            limits.max_alloc = Some(64 * 1024 * 1024);
                                            r.limits(limits);
                                        });
                                        let _ = decoded;
                                        if let Some(Ok(image)) = reader.map(|r| r.decode()) {
                                            let rgba = image.to_rgba8();
                                            let size =
                                                [rgba.width() as usize, rgba.height() as usize];
                                            self.browser_image = Some(ctx.load_texture(
                                                "site-screenshot",
                                                egui::ColorImage::from_rgba_unmultiplied(
                                                    size, &rgba,
                                                ),
                                                Default::default(),
                                            ));
                                        }
                                    }
                                }
                            }
                        }
                        self.tool_output = displayed_tool_output(&value);
                    }
                    Err(e) => self.tool_output = e,
                },
            }
        }
        if self.rx.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
    fn gateway(&mut self, action: &str, payload: Value) {
        if (action == "browser" && !self.gateway_browser)
            || (action == "run" && !self.gateway_runner)
        {
            self.tool_output = self.gateway_status.clone();
            return;
        }

        if self.rx.is_some() {
            return;
        }
        let cfg = self.state.config.clone();
        let action = action.to_owned();
        let (tx, rx) = mpsc::channel();
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.rx = Some(rx);
        self.tool_output = "Выполняется…".into();
        thread::spawn(move || {
            let result = if action == "run" {
                api::run_project(&cfg, payload, &cancel)
            } else {
                api::gateway(&cfg, &action, payload)
            };
            let _ = tx.send(Reply::Tool(result));
        });
    }
    fn file_dirty(&self)->bool { self.file_loaded.as_ref().is_some_and(|(_,_,original)|original!=&self.file_content) }
    fn read_files(&mut self) {
        if self.file_dirty(){if let Some((_,path,_))=&self.file_loaded{self.file_path=path.clone();}self.file_note="Есть несохранённые изменения. Сохраните или отмените правку перед переходом".into();return;}
        match workspace::tool(&self.state.config.workspace,&json!({"action":"list","path":self.file_path})) {
            Ok(v)=>{self.file_entries=v["entries"].as_array().cloned().unwrap_or_default();self.file_content.clear();self.file_loaded=None;self.file_editing=false;self.file_note=if v["truncated"]==true{"Список неполный: показаны первые 500 записей".into()}else{String::new()};},
            Err(_)=>match workspace::tool(&self.state.config.workspace,&json!({"action":"read","path":self.file_path})){
                Ok(v)=>{self.file_content=v["content"].as_str().unwrap_or("").into();self.file_loaded=Some((self.state.config.workspace.clone(),self.file_path.clone(),self.file_content.clone()));self.file_editing=false;self.file_markdown=true;self.file_entries.clear();self.file_note="Просмотр сохранённого файла".into();},
                Err(e)=>{self.file_loaded=None;self.file_content.clear();self.file_entries.clear();self.file_editing=false;self.file_note=e;},
            }
        }
    }
    fn show_file_diff(&mut self, ui: &mut egui::Ui) {
        let Some((_,_,original))=self.file_loaded.as_ref() else { return; };
        use std::hash::{Hash, Hasher};
        let mut hasher=std::collections::hash_map::DefaultHasher::new();
        (original,&self.file_content).hash(&mut hasher);
        let key=hasher.finish();
        if self.file_diff_cache.as_ref().is_none_or(|(cached,_)|*cached!=key) {
            let text=match crate::file_diff::preview(original,&self.file_content) { Ok(preview)=>preview.text,Err(error)=>error.to_string() };
            self.file_diff_cache=Some((key,text));
        }
        if let Some((_,text))=&self.file_diff_cache {
            egui::ScrollArea::both().id_salt("saved-edit-diff").max_height(220.0).show(ui,|ui| {
                for line in text.lines() {
                    let color=if line.starts_with('+') {Color32::from_rgb(130,210,168)} else if line.starts_with('-') {Color32::from_rgb(238,145,145)} else {ui_theme::MUTED};
                    ui.add(egui::Label::new(RichText::new(line).monospace().color(color)).extend());
                }
            });
        }
    }
    fn save_viewed_file(&mut self){
        if self.rx.is_some()||!self.file_editing{self.file_note="Сохранение доступно только в режиме правки без выполняющейся задачи".into();return;}
        let Some((root,path,original))=self.file_loaded.clone() else{self.file_note="Сначала откройте файл".into();return;};
        if root!=self.state.config.workspace||path!=self.file_path{self.file_note="Папка или путь изменились. Откройте файл заново".into();return;}
        match save_file_buffer(&root,&path,&original,&self.file_content){Ok(())=>{self.file_loaded=Some((root,path,self.file_content.clone()));self.file_note="Файл записан и проверен".into();},Err(e)=>self.file_note=e}
    }
    fn preview_saved_file(&mut self){
        if self.rx.is_some(){self.file_note="Браузер занят: дождитесь завершения задачи".into();return;}
        match saved_preview_payload(&self.state.config.workspace,&self.file_path){Ok(payload)=>{self.browser_ticket=None;self.browser_image=None;self.browser_file_preview=None;self.browser_url.clear();self.panel=Panel::Browser;self.gateway("browser",payload);},Err(e)=>self.file_note=e}
    }
    fn select_project(&mut self, p: &str) {
        match state::select_project(&mut self.state, p) {
            Ok(()) => {
                self.file_path = p.into();
                self.save();
            }
            Err(e) => self.notice = e,
        }
    }
    fn markdown(&mut self, ui: &mut egui::Ui, id: &str, text: &str) {
        if let Some(view) = evidence_view(text) {
            let color = if view.warning {
                Color32::from_rgb(239, 185, 112)
            } else {
                Color32::from_rgb(158, 180, 171)
            };
            egui::CollapsingHeader::new(RichText::new(&view.summary).small().color(color))
                .id_salt((id, "action-evidence"))
                .default_open(false)
                .show(ui, |ui| {
                    self.markdown_raw(ui, &format!("{id}-evidence"), view.evidence)
                });
            if let Some(note) = view.note {
                ui.add_space(6.0);
                ui.add(egui::Label::new(RichText::new(app_note_text(note)).color(color)).wrap());
            }
            if !view.model.trim().is_empty()
                && !(view.note.is_some() && view.model.trim() == "Модель не вернула текст")
            {
                self.markdown_raw(ui, &format!("{id}-model"), view.model);
            }
        } else {
            self.markdown_raw(ui, id, text);
        }
    }
    fn open_file_reference(&mut self, path: &str, browser: bool) {
        if self.file_dirty() { self.notice="Сначала сохраните или отмените правку открытого файла".into(); return; }
        if browser && (self.rx.is_some() || !self.gateway_browser) { self.notice="Дождитесь завершения задачи и подключите браузер сайтов".into(); return; }
        let project=self.active().and_then(|d| d.project.as_deref());
        let targets=crate::file_links::extract(&self.state.config.workspace,project,path);
        let Some(path)=targets.get(path).cloned() else { self.notice="Файл недоступен в текущем проекте или уже удалён".into(); return; };
        match workspace::tool(&self.state.config.workspace,&json!({"action":"read","path":path})) {
            Ok(value)=>{
                let Some(content)=value["content"].as_str() else { self.notice="Файл не прочитан".into(); return; };
                self.file_path=path.clone();self.file_content=content.into();
                self.file_loaded=Some((self.state.config.workspace.clone(),path,content.into()));
                self.file_editing=false;self.file_markdown=true;self.file_entries.clear();
                self.file_note="Просмотр сохранённого файла".into();self.panel=Panel::Files;
                if browser { self.preview_saved_file(); }
            },
            Err(error)=>self.notice=error,
        }
    }
    fn reveal_file_reference(&mut self, path: &str) {
        let project=self.active().and_then(|d| d.project.as_deref());
        let targets=crate::file_links::extract(&self.state.config.workspace,project,path);
        let Some(path)=targets.get(path) else { self.notice="Файл недоступен в текущем проекте или уже удалён".into(); return; };
        self.notice=match crate::explorer::reveal(&self.state.config.workspace,path) {
            Ok(())=>"Файл выбран в Проводнике Windows".into(),Err(error)=>error,
        };
    }
    fn markdown_chunk(&mut self, ui: &mut egui::Ui, text: &str, links: bool) {
        if !links { CommonMarkViewer::new().show(ui,&mut self.cache,text); return; }
        use std::hash::{Hash, Hasher};
        let root=self.state.config.workspace.clone();
        let project=self.active().and_then(|d|d.project.clone());
        let mut hash=std::collections::hash_map::DefaultHasher::new();
        (&root,&project,text).hash(&mut hash);let key=hash.finish();
        let fresh=self.file_link_cache.get(&key).is_some_and(|(at,_)|at.elapsed()<std::time::Duration::from_secs(2));
        if !fresh {
            if self.file_link_cache.len()>=64 { self.file_link_cache.clear(); }
            self.file_link_cache.insert(key,(std::time::Instant::now(),crate::file_links::extract(&root,project.as_deref(),text)));
        }
        let targets=self.file_link_cache.get(&key).unwrap().1.clone();
        let action=std::cell::RefCell::new(None::<(String,egui_commonmark::FileLinkAction)>);
        let resolve=|name:&str|targets.get(name).cloned();
        let open=|path:&str,action_kind:egui_commonmark::FileLinkAction|{action.replace(Some((path.into(),action_kind)));};
        CommonMarkViewer::new().file_links(egui_commonmark::FileLinkHooks{resolve:&resolve,open:&open,browser_enabled:self.rx.is_none()&&self.gateway_browser}).show(ui,&mut self.cache,text);
        if let Some((path,kind))=action.into_inner(){match kind {egui_commonmark::FileLinkAction::Reveal=>self.reveal_file_reference(&path),egui_commonmark::FileLinkAction::Open=>self.open_file_reference(&path,false),egui_commonmark::FileLinkAction::Preview=>self.open_file_reference(&path,true)}}
    }
    fn markdown_raw(&mut self, ui: &mut egui::Ui, id: &str, text: &str) {
        ui.push_id(id, |ui| {
            let mut remaining = text;
            let mut part = 0;
            while let Some(start) = remaining.find("<details>") {
                self.markdown_chunk(ui, &remaining[..start], id != "saved-file-preview");
                let rest = &remaining[start + 9..];
                let Some(end) = rest.find("</details>") else {
                    self.markdown_chunk(ui, &remaining[start..], id != "saved-file-preview");
                    return;
                };
                let body = &rest[..end];
                let (title, content) = if let Some(s) = body.find("<summary>") {
                    if let Some(e) = body[s + 9..].find("</summary>") {
                        (&body[s + 9..s + 9 + e], &body[s + 9 + e + 10..])
                    } else {
                        ("Подробности", body)
                    }
                } else {
                    ("Подробности", body)
                };
                egui::CollapsingHeader::new(title)
                    .id_salt((id, part))
                    .show(ui, |ui| {
                        self.markdown_chunk(ui, content, id != "saved-file-preview");
                    });
                remaining = &rest[end + 10..];
                part += 1;
            }
            for (index, chunk) in remaining.split("||").enumerate() {
                if index % 2 == 1 {
                    egui::CollapsingHeader::new("Скрытый текст")
                        .id_salt((id, "spoiler", index))
                        .show(ui, |ui| {
                            self.markdown_chunk(ui, chunk, id != "saved-file-preview");
                        });
                } else {
                    self.markdown_chunk(ui, chunk, id != "saved-file-preview");
                }
            }
        });
    }
    fn check_update(&mut self) {
        if self.update_rx.is_some() {
            return;
        }
        let data = self.data.clone();
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        self.last_update = std::time::Instant::now();
        self.update_status = "Проверяю подписи обновлений…".into();
        thread::spawn(move || {
            let _ = tx.send(updater::check(&data));
        });
    }
    fn background(&mut self, ctx: &egui::Context) {
        if self.state.config.auto_updates
            && self.rx.is_none()
            && self.last_update.elapsed().as_secs() >= 21600
        {
            self.check_update();
        }
        if let Some(result) = self.update_rx.as_ref().and_then(|r| r.try_recv().ok()) {
            self.update_status = result.unwrap_or_else(|e| format!("Обновления: {e}"));
            self.update_rx = None;
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
    }
    fn capture_links(&mut self, ctx: &egui::Context) {
        let mut url = None;
        ctx.output_mut(|o| {
            #[allow(deprecated)]
            {
                if let Some(open) = o.open_url.take() {
                    url = Some(open.url);
                }
            }
            o.commands.retain(|c| {
                if let egui::OutputCommand::OpenUrl(open) = c {
                    url = Some(open.url.clone());
                    false
                } else {
                    true
                }
            });
        });
        if let Some(url) = url {
            if url.starts_with("https://") || url.starts_with("http://") {
                self.browser_url = url;
                self.panel = Panel::Browser;
                self.tool_output =
                    "Ссылка подготовлена. Нажмите «Открыть сайт» для отдельного Chromium.".into();
            } else {
                self.notice = "Поддерживаются ссылки HTTP и HTTPS".into();
            }
        }
    }
    fn chat_menu(&mut self, ui: &mut egui::Ui, c: &Dialog) {
        if measured(
            "chat-delete-menu",
            ui.add_enabled(
                self.rx.is_none(),
                egui::Button::new("Удалить чат в корзину"),
            ),
        )
        .clicked()
        {
            self.confirm_delete = Some(c.id.clone());
            ui.close_menu();
        }
    }
    fn chat_row(&mut self, ui: &mut egui::Ui, c: &Dialog) {
        ui.push_id(&c.id, |ui| {
            ui.scope(|ui| {
                ui.spacing_mut().interact_size.y = 32.0;
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
                ui.horizontal(|ui| {
                    let selected = c.id == self.state.active;
                    let width =
                        (ui.available_width() - 34.0 - ui.spacing().item_spacing.x).max(20.0);
                    let response = measured(
                        &format!("chat-row-{}", c.id),
                        ui.allocate_ui_with_layout(
                            egui::vec2(width, 32.0),
                            egui::Layout::top_down(egui::Align::Min),
                            |ui| {
                                ui.add(
                                    egui::Button::new(&c.title)
                                        .min_size(egui::vec2(width, 32.0))
                                        .frame(selected)
                                        .fill(if selected {
                                            Color32::from_rgb(47, 47, 47)
                                        } else {
                                            Color32::TRANSPARENT
                                        })
                                        .stroke(egui::Stroke::NONE)
                                        .corner_radius(7)
                                        .truncate(),
                                )
                            },
                        )
                        .inner,
                    )
                    .on_hover_text(&c.title);
                    if response.clicked() {
                        self.state.active = c.id.clone();
                        self.save();
                    }
                    response.context_menu(|ui| self.chat_menu(ui, c));
                    let menu = ui.menu_button(ui_theme::icon_text(Icon::More, 16.0), |ui| {
                        self.chat_menu(ui, c)
                    });
                    named_button(
                        measured(&format!("chat-more-{}", c.id), menu.response),
                        &format!("Меню чата: {}", c.title),
                    )
                    .on_hover_text("Действия с чатом");
                });
            })
        });
    }
    fn delete_chat(&mut self, id: &str) {
        if self.rx.is_some() {
            return;
        }
        let mut next = self.state.clone();
        match state::delete_dialog(&mut next, id).and_then(|()| state::save(&self.data, &next)) {
            Ok(()) => {
                self.state = next;
                self.notice = "Чат перемещён в корзину".into();
            }
            Err(error) => self.notice = error,
        }
    }
    fn clear_trash(&mut self) {
        if self.rx.is_some() || self.trash_clear_word.trim() != "УДАЛИТЬ" {
            return;
        }
        let Some(target) = self.confirm_clear_trash.clone() else {
            return;
        };
        let result = match target {
            TrashClear::Chats(expected) => {
                let mut next = self.state.clone();
                state::clear_chat_trash(&mut next, &expected).and_then(|count| {
                    state::save(&self.data, &next)?;
                    self.state = next;
                    Ok(count)
                })
            }
            TrashClear::Projects(root, expected) => {
                if root != self.state.config.workspace {
                    Err("Рабочая папка изменилась. Откройте очистку заново".into())
                } else {
                    workspace::purge_trashed_projects(&root, &expected)
                }
            }
        };
        self.notice = match result {
            Ok(count) => format!("Удалено записей из корзины: {count}"),
            Err(error) => error,
        };
        self.confirm_clear_trash = None;
        self.trash_clear_word.clear();
    }
    fn new_chat(&mut self) {
        if self.rx.is_some() {
            return;
        }
        let project = self
            .project()
            .filter(|p| workspace::project_available(&self.state.config.workspace, p).is_ok());
        match state::new_dialog(&mut self.state, project) {
            Ok(_) => self.save(),
            Err(error) => self.notice = error,
        }
    }
    fn delete_current_file(&mut self) {
        if self.rx.is_some() || self.file_dirty() {
            return;
        }
        if workspace::project_available(&self.state.config.workspace, &self.file_path).is_ok() {
            self.confirm_delete_project =
                Some((self.state.config.workspace.clone(), self.file_path.clone()));
            return;
        }
        match workspace::tool(
            &self.state.config.workspace,
            &json!({"action":"delete","path":self.file_path}),
        ) {
            Ok(_) => {
                self.file_loaded=None;self.file_content.clear();self.file_entries.clear();self.file_editing=false;
                self.file_note = "Перемещено в корзину файлов".into();
            }
            Err(error) => self.file_note = error,
        }
    }
    fn remove_project(&mut self, expected_root: &str, name: &str) {
        if self.state.config.workspace != expected_root {
            self.notice = "Рабочая папка изменилась. Откройте меню удаления проекта заново".into();
            return;
        }
        if self.rx.is_some() {
            self.notice = "Сначала остановите выполняемую задачу".into();
            return;
        }
        if self.file_dirty(){self.notice="Сначала сохраните или отмените правку открытого файла".into();return;}
        match workspace::trash_project(&self.state.config.workspace, name) {
            Ok(()) => {
                self.projects =
                    workspace::projects(&self.state.config.workspace).unwrap_or_default();
                self.file_entries.clear();
                self.file_content.clear();
                self.file_loaded=None;
                self.file_editing=false;
                self.file_path = ".".into();
                self.notice = format!("Проект «{name}» перемещён в корзину. Чаты сохранены в недавних. Восстановление: Сессии и корзина → Корзина проектов");
            }
            Err(error) => self.notice = error,
        }
    }
    fn recover_project(&mut self, id: &str, name: &str) {
        if self.rx.is_some() {
            self.notice = "Сначала остановите выполняемую задачу".into();
            return;
        }
        match workspace::restore_project(&self.state.config.workspace, id, name) {
            Ok(()) => {
                self.projects =
                    workspace::projects(&self.state.config.workspace).unwrap_or_default();
                self.notice = format!("Проект «{name}» восстановлен вместе с файлами");
            }
            Err(error) => self.notice = error,
        }
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("candy-rail")
            .exact_width(48.0)
            .resizable(false)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(27, 27, 27))
                    .inner_margin(4),
            )
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    if measured(
                        "sidebar-toggle",
                        ui_theme::icon_button(
                            ui,
                            Icon::Sidebar,
                            "Показать или скрыть проекты и чаты",
                            24.0,
                        ),
                    )
                    .clicked()
                    {
                        self.sidebar_open = !self.sidebar_open;
                    }
                    ui.add_space(8.0);
                    if ui
                        .add_enabled_ui(self.rx.is_none(), |ui| {
                            ui_theme::icon_button(ui, Icon::NewChat, "Новый чат", 24.0)
                        })
                        .inner
                        .clicked()
                    {
                        self.new_chat();
                    }
                    if ui_theme::icon_button(ui, Icon::Folder, "Файлы и проекты", 24.0).clicked()
                    {
                        self.file_path = self.project().unwrap_or_else(|| ".".into());
                        self.read_files();
                        self.panel = Panel::Files;
                    }
                    if measured(
                        "sidebar-sessions",
                        ui_theme::icon_button(ui, Icon::Archive, "Сессии и корзина чатов", 24.0),
                    )
                    .clicked()
                    {
                        self.panel = Panel::Sessions;
                    }
                    if ui
                        .add_enabled_ui(self.gateway_browser, |ui| {
                            ui_theme::icon_button(ui, Icon::Browser, "Браузер сайта", 24.0)
                        })
                        .inner
                        .on_hover_text(if self.gateway_browser {
                            "Браузер сайта"
                        } else {
                            "Подключите локальный шлюз в настройках"
                        })
                        .clicked()
                    {
                        self.panel = Panel::Browser;
                    }
                    if ui
                        .add_enabled_ui(self.gateway_runner, |ui| {
                            ui_theme::icon_button(ui, Icon::Run, "Запуск кода", 24.0)
                        })
                        .inner
                        .on_hover_text(if self.gateway_runner {
                            "Запуск кода"
                        } else {
                            "Подключите локальный шлюз в настройках"
                        })
                        .clicked()
                    {
                        self.panel = Panel::Run;
                    }
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::Center), |ui| {
                        if named_button(
                            measured(
                                "sidebar-about",
                                ui.add_sized(
                                    [40.0, 40.0],
                                    egui::ImageButton::new(
                                        egui::Image::new(&self.brand_texture)
                                            .fit_to_exact_size(egui::vec2(28.0, 28.0)),
                                    )
                                    .frame(false),
                                ),
                            ),
                            "О Atomic Agent",
                        )
                        .on_hover_text("Atomic Agent")
                        .clicked()
                        {
                            self.panel = Panel::About;
                        }
                        if measured(
                            "sidebar-settings",
                            ui_theme::icon_button(ui, Icon::Settings, "Настройки", 24.0),
                        )
                        .clicked()
                        {
                            self.settings = self.state.config.clone();
                            self.panel = Panel::Settings;
                        }
                    });
                });
            });
        if !self.sidebar_open {
            return;
        }
        let sidebar_max = (ctx.screen_rect().width() - 48.0 - 440.0).clamp(220.0, 340.0);
        egui::SidePanel::left("sidebar-projects-v3")
            .resizable(true)
            .default_width(264.0_f32.min(sidebar_max))
            .width_range(220.0..=sidebar_max)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(27, 27, 27))
                    .inner_margin(egui::Margin {
                        left: 8,
                        right: 10,
                        top: 12,
                        bottom: 12,
                    }),
            )
            .show(ctx, |outer| {
                let (rect, _) =
                    outer.allocate_exact_size(outer.available_size(), egui::Sense::hover());
                let mut ui = outer.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                ui.set_clip_rect(rect);
                ui.spacing_mut().interact_size.y = 32.0;
                ui.spacing_mut().button_padding = egui::vec2(8.0, 3.0);
                ui.spacing_mut().item_spacing.y = 2.0;
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Atomic Agent").size(19.0).strong());
                        ui.label(RichText::new("от MintCandy").small().weak());
                    });
                });
                ui.add_space(12.0);
                if ui
                    .add_enabled(
                        self.rx.is_none(),
                        egui::Button::new("Новый чат")
                            .frame(false)
                            .min_size(egui::vec2(ui.available_width(), 32.0)),
                    )
                    .clicked()
                {
                    self.new_chat();
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .hint_text("Поиск")
                        .margin(egui::Margin::symmetric(8, 5))
                        .desired_width(ui.available_width()),
                );
                ui.add_space(16.0);
                egui::ScrollArea::vertical()
                    .id_salt("project-chat-list-v3")
                    .auto_shrink([false, false])
                    .max_height((ui.available_height() - 32.0).max(40.0))
                    .show(&mut ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("Проекты").small().weak());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui_theme::icon_button(ui, Icon::Plus, "Создать проект", 16.0)
                                        .clicked()
                                    {
                                        self.panel = Panel::Files;
                                        self.new_project.clear();
                                    }
                                },
                            );
                        });
                        let term = self.search.to_lowercase();
                        for p in self.projects.clone() {
                            let linked: Vec<_> = self
                                .state
                                .chats
                                .iter()
                                .filter(|c| c.project.as_deref() == Some(&p))
                                .cloned()
                                .collect();
                            if !term.is_empty()
                                && !p.to_lowercase().contains(&term)
                                && !linked
                                    .iter()
                                    .any(|c| c.title.to_lowercase().contains(&term))
                            {
                                continue;
                            }
                            let selected = self.project().as_deref() == Some(&p);
                            let header = egui::CollapsingHeader::new(&p)
                                .id_salt(("project-v3", &p))
                                .show_background(false)
                                .default_open(selected)
                                .open(if term.is_empty() { None } else { Some(true) })
                                .show(ui, |ui| {
                                    for c in linked {
                                        if term.is_empty()
                                            || p.to_lowercase().contains(&term)
                                            || c.title.to_lowercase().contains(&term)
                                        {
                                            self.chat_row(ui, &c);
                                        }
                                    }
                                });
                            if header.header_response.clicked() {
                                self.select_project(&p);
                            }
                            header
                                .header_response
                                .on_hover_text("Правой кнопкой: открыть файлы или удалить проект")
                                .context_menu(|ui| {
                                    if ui.button("Открыть файлы проекта").clicked()
                                    {
                                        self.file_path = p.clone();
                                        self.read_files();
                                        self.panel = Panel::Files;
                                        ui.close_menu();
                                    }
                                    if measured(
                                        "project-delete-menu",
                                        ui.add_enabled(
                                            self.rx.is_none(),
                                            egui::Button::new("Удалить проект в корзину"),
                                        ),
                                    )
                                    .clicked()
                                    {
                                        self.confirm_delete_project =
                                            Some((self.state.config.workspace.clone(), p.clone()));
                                        ui.close_menu();
                                    }
                                });
                        }
                        ui.add_space(16.0);
                        ui.label(RichText::new("Недавние чаты").small().weak());
                        ui.add_space(4.0);
                        for c in self.state.chats.clone() {
                            if c.project.is_some()
                                && self.projects.iter().any(|p| Some(p) == c.project.as_ref())
                            {
                                continue;
                            }
                            if term.is_empty() || c.title.to_lowercase().contains(&term) {
                                self.chat_row(ui, &c);
                            }
                        }
                    });
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.state.config.workspace)
                            .size(10.0)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.state.config.workspace);
            });
    }
    fn compact_busy_status(&mut self,ui:&mut egui::Ui){
        let pending=self.state.tasks.get(&self.state.active).is_some_and(|t|t.inflight.is_some());
        let label=if self.gguf.busy(){self.gguf.status_message()}else if self.bootstrap_rx.is_some(){"Запускается локальная модель. Ожидаю готовности сервера"}else if self.cancel.load(Ordering::Relaxed){"Остановка запрошена; ожидаю текущую операцию"}else if self.live_task_visible()&&!pending{"Модель готовит следующий шаг"}else if pending{"Выполняется операция инструмента"}else{"Atomic Agent работает"};
        let row=ui.allocate_ui_with_layout(egui::vec2(ui.available_width(),24.0),egui::Layout::left_to_right(egui::Align::Center),|ui|{
            let angle=ui.input(|i|i.time) as f32*0.9;
            ui.add(egui::Image::new(&self.brand_texture).fit_to_exact_size(egui::vec2(18.0,18.0)).rotate(angle,egui::vec2(0.5,0.5)));
            ui.add(egui::Label::new(RichText::new(label).size(12.0).weak()).truncate()).on_hover_text(label);
        });
        measured("composer-busy-status",row.response);
    }
    fn composer(&mut self, ctx: &egui::Context) {
        let show_progress =
            self.bootstrap_rx.is_some() || self.rx.is_some()||self.gguf.busy();
        let font = egui::TextStyle::Body.resolve(&ctx.style());
        let available_width = (ctx.available_rect().width() - 32.0).min(760.0);
        let line = ctx.fonts(|f| f.row_height(&font));
        let editor_width = (available_width - 24.0 - 16.0).max(40.0);
        let text_height = ctx.fonts(|f| {
            f.layout(self.draft.clone(), font, Color32::WHITE, editor_width)
                .size()
                .y
        });
        let editor_height = text_height.clamp(line * 2.0, line * 6.0) + 2.0;
        let height = editor_height
            + 40.0
            + 10.0
            + 24.0
            + 20.0
            + if self.notice.is_empty() { 0.0 } else { 50.0 }
            + if show_progress { 28.0 } else { 0.0 };
        egui::TopBottomPanel::bottom("composer")
            .exact_height(height)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(25, 25, 25))
                    .inner_margin(egui::Margin {
                        left: 16,
                        right: 16,
                        top: 8,
                        bottom: 12,
                    }),
            )
            .show(ctx, |outer| {
                let width=outer.available_width().min(760.0);
                let rect=egui::Rect::from_min_size(outer.min_rect().min+egui::vec2((outer.available_width()-width)/2.0,0.0),egui::vec2(width,outer.available_height()));
                let mut child=outer.new_child(egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::top_down(egui::Align::Min)));
                child.set_clip_rect(rect);
                let ui=&mut child;
                if !self.notice.is_empty() {
                    let notice = self.notice.clone();
                    let label = format!(
                        "Сообщение · {}…",
                        notice.chars().take(22).collect::<String>()
                    );
                    let response = ui.menu_button(
                        RichText::new(label).color(Color32::from_rgb(239, 185, 112)),
                        |ui| {
                            ui.set_width((ctx.screen_rect().width() - 64.0).min(540.0));
                            egui::ScrollArea::vertical()
                                .max_height(220.0)
                                .show(ui, |ui| {
                                    ui.label(&notice);
                                });
                        },
                    );
                    measured("composer-notice", response.response)
                        .on_hover_text("Нажмите, чтобы прочитать полное сообщение");
                }
                if show_progress { self.compact_busy_status(ui); }
                let shortcut = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                let mut focused = false;
                let composer = egui::Frame::new()
                    .fill(Color32::from_rgb(35, 37, 39))
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_gray(62)))
                    .corner_radius(20)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("composer-input-scroll")
                            .min_scrolled_height(line * 2.0)
                            .max_height(editor_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                let r = ui.add(
                                    egui::TextEdit::multiline(&mut self.draft)
                                        .font(egui::TextStyle::Body)
                                        .margin(egui::Margin::ZERO)
                                        .id_salt("composer-input")
                                        .frame(false)
                                        .char_limit(262144)
                                        .hint_text("Поручите задачу Atomic Agent")
                                        .desired_rows(2)
                                        .desired_width(ui.available_width()),
                                );
                                focused = r.has_focus();
                                measured("composer-input", r);
                            });
                        ui.horizontal(|ui| {
                            named_button(measured("composer-tools",ui.menu_button(ui_theme::icon(Icon::Plus,20.0),|ui| {
                                if ui.button("Файлы проекта").clicked(){self.file_path=self.project().unwrap_or_else(||".".into());self.read_files();self.panel=Panel::Files;ui.close_menu();}
                                if ui.add_enabled(self.gateway_browser,egui::Button::new("Браузер сайта")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.panel=Panel::Browser;ui.close_menu();}
                                if ui.add_enabled(self.gateway_runner,egui::Button::new("Запуск кода")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.panel=Panel::Run;ui.close_menu();}
                                if ui.button("Сохранить сессию").clicked(){self.show_snapshot_name=true;ui.close_menu();}
                            }).response),"Инструменты и сессия").on_hover_text("Инструменты и сессия");
                            measured(
                                "composer-agent",
                                ui.menu_button(
                                    match self.state.prefs.mode.as_str() {
                                        "manual" => "Агент · Вручную",
                                        "read-only" => "Агент · Чтение",
                                        _ => "Агент · Авто",
                                    },
                                    |ui| {
                                        ui.label("Режим работы");
                                        for (id, label) in [
                                            ("auto", "Авто · файлы и тесты"),
                                            ("manual", "Изменения вручную"),
                                            ("read-only", "Только чтение"),
                                        ] {
                                            if ui
                                                .add_enabled(
                                                    self.rx.is_none(),
                                                    egui::Button::new(label)
                                                        .selected(self.state.prefs.mode == id),
                                                )
                                                .clicked()
                                            {
                                                self.state.prefs.mode = id.into();
                                                self.save();
                                                ui.close_menu();
                                            }
                                        }
                                        ui.separator();
                                        if ui.button("Правила и свои режимы").clicked()
                                        {
                                            self.panel = Panel::Rules;
                                            ui.close_menu();
                                        }
                                        if ui.button("Подключение и настройки").clicked()
                                        {
                                            self.settings = self.state.config.clone();
                                            self.panel = Panel::Settings;
                                            ui.close_menu();
                                        }
                                        if ui.button("Сессии и восстановление").clicked()
                                        {
                                            self.panel = Panel::Sessions;
                                            ui.close_menu();
                                        }
                                    },
                                )
                                .response,
                            );
                            ui.add_space((ui.available_width()-230.0-56.0).max(0.0));
                            let model_width = (ui.available_width() - 56.0).clamp(70.0, 230.0);
                            let r = egui::ComboBox::from_id_salt("model")
                                .width(model_width)
                                .truncate()
                                .selected_text(if self.state.config.model.is_empty() {
                                    "Выберите модель"
                                } else {
                                    &self.state.config.model
                                })
                                .show_ui(ui, |ui| {
                                    if self.rx.is_some() {
                                        ui.disable();
                                    }
                                    for id in if self.catalog_matches(&self.state.config) {
                                        self.models.clone()
                                    } else {
                                        vec![]
                                    } {
                                        if ui
                                            .selectable_value(
                                                &mut self.state.config.model,
                                                id.clone(),
                                                id,
                                            )
                                            .changed()
                                        {
                                            self.save();
                                        }
                                    }
                                    if ui.button("Подключить другой сервер").clicked()
                                    {
                                        self.settings = self.state.config.clone();
                                        self.panel = Panel::Settings;
                                        ui.close_menu();
                                    }
                                });
                            measured("composer-model", r.response);
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if self.rx.is_some() {
                                        if named_button(measured(
                                            "composer-send",
                                            ui.add_sized([40.0, 40.0], egui::Button::new(ui_theme::icon(Icon::Stop,20.0)).frame(false)),
                                        ),"Остановить задачу")
                                        .on_hover_text("Запросить остановку; текущая операция может ещё завершаться")
                                        .clicked()
                                        {
                                            self.request_stop();
                                        }
                                    } else {
                                        let label = ui_theme::icon(Icon::ArrowUp,20.0);
                                        if named_button(measured(
                                            "composer-send",
                                            ui.add_sized(
                                                [40.0, 40.0],
                                                egui::Button::new(label.color(Color32::from_gray(28))).fill(Color32::from_gray(232)).stroke(egui::Stroke::NONE).corner_radius(20),
                                            ),
                                        ),if Self::model_configured(&self.state.config){"Отправить сообщение"}else{"Подключить модель"})
                                        .on_hover_text(
                                            if Self::model_configured(&self.state.config) {
                                                "Отправить"
                                            } else {
                                                "Подключить модель"
                                            },
                                        )
                                        .clicked()
                                        {
                                            self.submit();
                                        }
                                    }
                                },
                            );
                        });
                    });
                measured("composer-container",composer.response);
                if focused && shortcut {
                    self.submit();
                }
            });
    }
    fn central(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(25, 25, 25))
                    .inner_margin(egui::Margin {
                        left: 20,
                        right: 20,
                        top: 10,
                        bottom: 0,
                    }),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let title = self
                        .active()
                        .map(|d| d.title.clone())
                        .unwrap_or_else(|| "Новый чат".into());
                    let context = self
                        .project()
                        .map(|project| format!("{project} / {title}"))
                        .unwrap_or_else(|| title.clone());
                    let header_width = (ui.available_width() - 56.0).max(80.0);
                    ui.allocate_ui_with_layout(
                        egui::vec2(header_width, 40.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&context).size(14.0))
                                    .halign(egui::Align::Min)
                                    .truncate(),
                            )
                        },
                    )
                    .inner
                    .on_hover_text(context);
                    named_button(
                        measured(
                            "header-tools",
                            ui.menu_button(ui_theme::icon(Icon::More, 20.0), |ui| {
                                if ui.button("Файлы проекта").clicked() {
                                    self.file_path = self.project().unwrap_or_else(|| ".".into());
                                    self.read_files();
                                    self.panel = Panel::Files;
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        self.gateway_browser,
                                        egui::Button::new("Браузер сайта"),
                                    )
                                    .on_disabled_hover_text(
                                        "Подключите локальный шлюз в настройках",
                                    )
                                    .clicked()
                                {
                                    self.panel = Panel::Browser;
                                    ui.close_menu();
                                }
                                if ui
                                    .add_enabled(
                                        self.gateway_runner,
                                        egui::Button::new("Запуск кода"),
                                    )
                                    .on_disabled_hover_text(
                                        "Подключите локальный шлюз в настройках",
                                    )
                                    .clicked()
                                {
                                    self.panel = Panel::Run;
                                    ui.close_menu();
                                }
                            })
                            .response,
                        ),
                        "Инструменты чата",
                    );
                });
                self.running_task_banner(ui);
                if let Some(status) = self.header_connection_status() {
                    ui.add(egui::Label::new(RichText::new(status).small().weak()).truncate());
                }
                ui.add_space(8.0);
                let messages = self
                    .active()
                    .map(|d| d.messages.clone())
                    .unwrap_or_default();
                egui::ScrollArea::vertical()
                    .id_salt("conversation")
                    .stick_to_bottom(true)
                    .show(ui, |outer| {
                        let width = outer.available_width().min(760.0);
                        let left = (outer.available_width() - width) / 2.0;
                        let rect = egui::Rect::from_min_size(
                            outer.cursor().min + egui::vec2(left, 0.0),
                            egui::vec2(width, outer.available_height()),
                        );
                        let mut content = outer.new_child(
                            egui::UiBuilder::new()
                                .max_rect(rect)
                                .layout(egui::Layout::top_down(egui::Align::Min)),
                        );
                        let ui = &mut content;
                        if messages.is_empty() {
                            ui.add_space((ui.available_height() * 0.2).min(60.0));
                            ui.heading("С чем помочь?");
                            ui.label("Проекты, код и сайты - в собственном приложении Atomic Agent.");
                        }
                        for (index, m) in messages.iter().enumerate() {
                            ui.add_space(16.0);
                            if m.role == "user" {
                                let width = ui.available_width() * 0.84;
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Min),
                                    |ui| {
                                        let bubble = egui::Frame::new()
                                            .fill(Color32::from_rgb(44, 44, 44))
                                            .corner_radius(18)
                                            .inner_margin(14.0)
                                            .show(ui, |ui| {
                                                ui.set_max_width((width - 28.0).max(40.0));
                                                ui.add(
                                                    egui::Label::new(&m.content)
                                                        .halign(egui::Align::Min)
                                                        .wrap(),
                                                );
                                            });
                                        measured(&format!("message-user-{index}"), bubble.response);
                                    },
                                );
                            } else {
                                self.markdown(ui, &format!("msg-{index}"), &m.content);
                                if ui_theme::icon_button(ui, Icon::Copy, "Копировать ответ", 16.0)
                                    .clicked()
                                {
                                    ctx.copy_text(m.content.clone());
                                }
                            }
                            ui.add_space(10.0);
                        }
                        if self.stream_visible() {
                            let live = self.stream_text.clone();
                            let response = ui.vertical(|ui| {
                                ui.add_space(12.0);
                                ui.label(RichText::new(if self.stream_failed { "Незавершённый ответ. Текст не сохранён; действия не подтверждены." } else { "Ответ поступает..." }).small().weak());
                                self.markdown(ui, "live-response", &live);
                            }).response;
                            measured("live-answer", response);
                        }
                        // The live task belongs below the latest exchange, not above the conversation.
                        self.task_panel(ui);
                        outer.advance_cursor_after_rect(content.min_rect());
                    });
            });
    }
    fn windows(&mut self, ctx: &egui::Context) {
        let mut open = self.panel != Panel::None;
        let viewport = ctx.screen_rect();
        let window_width = (viewport.width() - 48.0).max(260.0);
        let window_height = (viewport.height() - 100.0).max(260.0);
        match self.panel {
            Panel::Welcome => {
                egui::Window::new("Добро пожаловать в Atomic Agent").default_width(620.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{
                    ui.heading("Выберите, с чего начать");
                    ui.label("Atomic Agent - нативный клиент. Для ответов нужен готовый OpenAI-совместимый сервер модели. Модели, Docker и Chromium автоматически не устанавливаются.");
                    ui.horizontal_wrapped(|ui|{
                        if ui.button("Подключить сервер модели").clicked(){self.welcome_connect=true;}
                        if ui.button("Только файлы").clicked(){self.choose_files_only();}
                    });
                    ui.label("Без модели доступны ручные операции с файлами, чаты, правила и сохранённые сессии.");
                    if self.welcome_connect{
                        ui.separator();ui.label("Адрес готового сервера (например, HTTPS URL провайдера с /v1)");
                        ui.add(egui::TextEdit::singleline(&mut self.settings.provider).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).char_limit(4096).desired_width(f32::INFINITY));
                        ui.label("Файл API-ключа, если сервер требует авторизацию. Укажите путь к защищённому файлу; сам ключ сюда не вводите.");
                        ui.add(egui::TextEdit::singleline(&mut self.settings.api_key_file).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).char_limit(4096).desired_width(f32::INFINITY));
                        if ui.button("Проверить сервер и получить модели").clicked(){self.refresh_models();}
                        if self.catalog_rx.is_some(){ui.spinner();ui.label("Проверка до 8 секунд. Настройки остаются доступны.");}
                        ui.label(&self.status);
                        egui::ComboBox::from_id_salt("welcome-model").selected_text(if self.settings.model.is_empty(){"Выберите модель"}else{&self.settings.model}).show_ui(ui,|ui|{for model in if self.catalog_matches(&self.settings){self.models.clone()}else{vec![]} {ui.selectable_value(&mut self.settings.model,model.clone(),model);}});
                        ui.label("Корневая папка проектов");ui.add(egui::TextEdit::singleline(&mut self.settings.workspace).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).char_limit(2048).desired_width(f32::INFINITY));
                        if ui.add_enabled(Self::model_configured(&self.settings)&&self.catalog_matches(&self.settings)&&self.models.contains(&self.settings.model),egui::Button::new("Сохранить и продолжить")).clicked(){
                            match crate::boundary::validate(&self.settings.workspace,&self.data){Ok(())=>{let mut config=self.settings.clone();config.setup_complete=true;if self.persist_config(config){self.panel=Panel::None;self.notice="Сервер модели подключён. Необязательные инструменты настраиваются отдельно".into();self.projects=workspace::projects(&self.state.config.workspace).unwrap_or_default();self.refresh_gateway();}},Err(e)=>self.notice=e}
                        }
                    }
                    if !self.notice.is_empty(){ui.label(&self.notice);}
                });
            }
            Panel::Settings => {
                egui::Window::new("Настройки Atomic Agent")
                    .open(&mut open)
                    .default_width(620.0_f32.min(window_width))
                    .max_width(window_width)
                    .constrain_to(viewport.shrink(16.0))
                    .vscroll(false)
                    .default_height(window_height)
                    .max_height(window_height)
                    .show(ctx, |ui| {
                        if self.rx.is_some() {
                            ui.disable();
                        }
                        let field_height = (ui.available_height() - 100.0)
                            .min(window_height - 110.0)
                            .max(140.0);
                        egui::ScrollArea::vertical()
                            .id_salt("settings-fields")
                            .max_height(field_height)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.label("Провайдер модели (OpenAI-совместимый URL)");
                                measured(
                                    "settings-provider",
                                    ui.add(
                                        egui::TextEdit::singleline(&mut self.settings.provider)
                                            .min_size(egui::vec2(0.0, 40.0))
                                            .margin(egui::Margin::symmetric(8, 8))
                                            .desired_width(ui.available_width()),
                                    ),
                                );
                                ui.label("Модель");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.model)
                                        .min_size(egui::vec2(0.0, 40.0))
                                        .margin(egui::Margin::symmetric(8, 8))
                                        .desired_width(ui.available_width()),
                                );
                                egui::ComboBox::from_id_salt("settings-model")
                                    .width(ui.available_width())
                                    .truncate()
                                    .selected_text("Модели проверенного сервера")
                                    .show_ui(ui, |ui| {
                                        for model in if self.catalog_matches(&self.settings) {
                                            self.models.clone()
                                        } else {
                                            vec![]
                                        } {
                                            ui.selectable_value(
                                                &mut self.settings.model,
                                                model.clone(),
                                                model,
                                            );
                                        }
                                    });
                                let was_busy=self.gguf.busy();
                                let registered=if local_runtime::configured(&self.data,&self.state.config.provider){Some((self.state.config.provider.as_str(),self.state.config.model.as_str()))}else{None};
                                self.gguf.show(ui,&self.data,self.rx.is_some()||self.bootstrap_rx.is_some(),registered);
                                if !was_busy&&self.gguf.busy(){self.gguf_origin=Some(self.state.config.clone());}
                                ui.label("Корневая папка проектов");
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.workspace)
                                        .min_size(egui::vec2(0.0, 40.0))
                                        .margin(egui::Margin::symmetric(8, 8))
                                        .desired_width(ui.available_width()),
                                );
                                ui.label(
                            "Изолированные инструменты (локальный шлюз, необязательно для чата)",
                        );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.gateway)
                                        .min_size(egui::vec2(0.0, 40.0))
                                        .margin(egui::Margin::symmetric(8, 8))
                                        .desired_width(ui.available_width()),
                                );
                                ui.label(&self.gateway_status);
                                if ui.button("Проверить локальный шлюз").clicked()
                                {
                                    if self.settings.gateway != self.state.config.gateway {
                                        self.gateway_status =
                                            "Сначала сохраните новый адрес шлюза".into();
                                    } else {
                                        self.refresh_gateway();
                                    }
                                }
                                ui.label(
                            "Файл API-ключа (необязательно; сам ключ не сохраняется в истории)",
                        );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.settings.api_key_file)
                                        .min_size(egui::vec2(0.0, 40.0))
                                        .margin(egui::Margin::symmetric(8, 8))
                                        .desired_width(ui.available_width()),
                                );
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Максимум токенов");
                                    ui.add(
                                        egui::DragValue::new(&mut self.settings.max_tokens)
                                            .range(1..=32768),
                                    );
                                    ui.label("Ожидание модели, с");
                                    ui.add(egui::DragValue::new(&mut self.settings.model_timeout_seconds).range(30..=900))
                                        .on_hover_text("Предел ожидания одного ответа модели. По умолчанию 300 секунд.");
                                    ui.label("Температура");
                                    ui.add(
                                        egui::DragValue::new(&mut self.settings.temperature)
                                            .range(0.0..=2.0)
                                            .speed(0.05),
                                    );
                                });
                                ui.checkbox(
                                    &mut self.settings.auto_updates,
                                    "Проверять подписанные обновления",
                                );
                                ui.checkbox(&mut self.settings.auto_start_local,"Запускать зарегистрированную локальную модель при открытии Atomic Agent");
                                if ui.add_enabled(self.bootstrap_rx.is_none() && self.rx.is_none() && local_runtime::configured(&self.data,&self.state.config.provider),egui::Button::new("Запустить локальную модель сейчас")).clicked(){self.start_local_runtime();}
                                ui.label(&self.update_status);
                                if ui
                                    .add_enabled(
                                        self.update_rx.is_none(),
                                        egui::Button::new("Проверить обновления сейчас"),
                                    )
                                    .clicked()
                                {
                                    self.check_update();
                                }
                                if ui
                                    .add_enabled(
                                        self.rx.is_none(),
                                        egui::Button::new(
                                            "Запустить установленные локальные службы",
                                        ),
                                    )
                                    .clicked()
                                {
                                    let (tx, rx) = mpsc::channel();
                                    self.rx = Some(rx);
                                    thread::spawn(move || {
                                        let result = services::start_existing()
                                            .map(|message| json!({"message":message}));
                                        let _ = tx.send(Reply::Tool(result));
                                    });
                                    self.notice = "Запуск локальных служб…".into();
                                }
                            });
                        ui.separator();
                        ui.horizontal_wrapped(|ui| {
                            if measured(
                                "settings-save",
                                ui.add_sized(
                                    [190.0, 40.0],
                                    egui::Button::new("Сохранить настройки"),
                                ),
                            )
                            .clicked()
                            {
                                match crate::boundary::validate(
                                    &self.settings.workspace,
                                    &self.data,
                                ) {
                                    Ok(()) => {
                                        let mut config = self.settings.clone();
                                        config.setup_complete = true;
                                        if self.persist_config(config) {
                                            self.notice = "Настройки сохранены".into();
                                            self.projects =
                                                workspace::projects(&self.state.config.workspace)
                                                    .unwrap_or_default();
                                            self.refresh_models();
                                            self.refresh_gateway();
                                        }
                                    }
                                    Err(e) => self.notice = e,
                                }
                            }
                            if measured(
                                "settings-refresh",
                                ui.add_sized(
                                    [220.0, 40.0],
                                    egui::Button::new("Обновить список моделей"),
                                ),
                            )
                            .clicked()
                            {
                                self.refresh_models();
                            }
                        });
                    });
            }
            Panel::Rules => {
                egui::Window::new("Правила и режимы")
                    .open(&mut open)
                    .default_width(660.0_f32.min(window_width))
                    .max_width(window_width)
                    .constrain_to(viewport.shrink(16.0))
                    .vscroll(true)
                    .max_height(window_height)
                    .show(ctx, |ui| {
                        if self.rx.is_some() {
                            ui.disable();
                        }
                        ui.label("Правила для новых запросов агента");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.state.prefs.rules)
                                .char_limit(6000)
                                .desired_rows(9)
                                .desired_width(f32::INFINITY),
                        );
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.profile_name)
                                    .min_size(egui::vec2(0.0, 40.0))
                                    .margin(egui::Margin::symmetric(8, 8))
                                    .char_limit(80),
                            );
                            if ui.button("Сохранить свой режим").clicked() {
                                if self.profile_name.trim().is_empty() {
                                    self.notice = "Введите название режима".into();
                                } else if self.state.prefs.profiles.len() >= 20 {
                                    self.notice = "Доступно до 20 режимов".into();
                                } else {
                                    self.state.prefs.profiles.push(RuleProfile {
                                        id: uuid::Uuid::new_v4().to_string(),
                                        name: self.profile_name.trim().into(),
                                        rules: self.state.prefs.rules.clone(),
                                        base_mode: self.state.prefs.mode.clone(),
                                    });
                                    self.save();
                                }
                            }
                        });
                        for p in self.state.prefs.profiles.clone() {
                            if ui.add(egui::Button::new(&p.name).truncate()).clicked() {
                                self.state.prefs.rules = p.rules;
                                self.state.prefs.mode = p.base_mode;
                                self.save();
                            }
                        }
                        if ui.button("Сохранить правила").clicked() {
                            self.notice = "Правила сохранены".into();
                            self.save();
                        }
                    });
            }
            Panel::Sessions => {
                egui::Window::new("Сессии и восстановление")
                    .open(&mut open)
                    .default_width(720.0_f32.min(window_width))
                    .max_width(window_width)
                    .constrain_to(viewport.shrink(16.0))
                    .vscroll(true)
                    .max_height(window_height)
                    .show(ctx, |ui| {
                        if self.rx.is_some() {
                            ui.disable();
                        }
                        if ui.button("Сохранить текущую сессию").clicked() {
                            self.session_name =
                                self.active().map(|d| d.title.clone()).unwrap_or_default();
                            self.show_snapshot_name = true;
                        }
                        ui.separator();
                        ui.label("Снимки");
                        for s in self.state.snapshots.clone() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(s.name.as_deref().unwrap_or(&s.dialog.title));
                                ui.label(RichText::new(&s.date).small().weak());
                                if ui.button("Восстановить").clicked() {
                                    match state::restore(&mut self.state, &s) {
                                        Ok(_) => self.save(),
                                        Err(e) => self.notice = e,
                                    }
                                }
                            });
                        }
                        ui.separator();
                        ui.label(format!("Корзина диалогов · {}", self.state.trash.len()));
                        if measured(
                            "trash-chats-clear",
                            ui.add_enabled(
                                !self.state.trash.is_empty(),
                                egui::Button::new("Очистить корзину чатов…"),
                            ),
                        )
                        .clicked()
                        {
                            self.confirm_clear_trash =
                                Some(TrashClear::Chats(self.state.trash.clone()));
                            self.trash_clear_word.clear();
                        }
                        for s in self.state.trash.clone() {
                            ui.horizontal_wrapped(|ui| {
                                ui.label(&s.dialog.title);
                                if ui.button("Восстановить").clicked() {
                                    match state::restore(&mut self.state, &s) {
                                        Ok(_) => self.save(),
                                        Err(e) => self.notice = e,
                                    }
                                }
                            });
                        }
                        ui.separator();
                        ui.label("Корзина проектов");
                        match workspace::trashed_projects(&self.state.config.workspace) {
                            Ok(projects) => {
                                if measured(
                                    "trash-projects-clear",
                                    ui.add_enabled(
                                        !projects.is_empty(),
                                        egui::Button::new("Очистить корзину проектов…"),
                                    ),
                                )
                                .clicked()
                                {
                                    self.confirm_clear_trash = Some(TrashClear::Projects(
                                        self.state.config.workspace.clone(),
                                        projects.clone(),
                                    ));
                                    self.trash_clear_word.clear();
                                }
                                if projects.is_empty() {
                                    ui.weak("Нет удалённых проектов");
                                }
                                for (id, name) in projects {
                                    ui.push_id(&id, |ui| {
                                        ui.horizontal_wrapped(|ui| {
                                            ui.label(&name);
                                            if ui.button("Восстановить проект").clicked()
                                            {
                                                self.recover_project(&id, &name);
                                            }
                                        })
                                    });
                                }
                            }
                            Err(error) => {
                                ui.label(error);
                            }
                        }
                        ui.separator();
                        ui.label("Файл полной резервной копии JSON");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.import_path)
                                .min_size(egui::vec2(0.0, 40.0))
                                .margin(egui::Margin::symmetric(8, 8))
                                .desired_width(f32::INFINITY),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if ui.button("Объединить из файла").clicked() {
                                match state::import_backup(
                                    &mut self.state,
                                    &PathBuf::from(&self.import_path),
                                ) {
                                    Ok(v) => {
                                        self.notice = v;
                                        self.save();
                                    }
                                    Err(e) => self.notice = e,
                                }
                            }
                            if ui.button("Экспорт всех данных").clicked() {
                                let p = self.data.join(format!(
                                    "candy-full-backup-{}.json",
                                    chrono::Utc::now().format("%Y%m%dT%H%M%SZ")
                                ));
                                match state::export_backup(&self.state, &p) {
                                    Ok(()) => self.notice = format!("Сохранено: {}", p.display()),
                                    Err(e) => self.notice = e,
                                }
                            }
                        });
                        ui.label(format!(
                            "{} диалогов · {} снимков · {} в корзине · {} режимов",
                            self.state.chats.len(),
                            self.state.snapshots.len(),
                            self.state.trash.len(),
                            self.state.prefs.profiles.len()
                        ));
                    });
            }
            Panel::Files => {
                egui::Window::new("Файлы проекта").open(&mut open).default_width(760.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{
                    ui.label(&self.state.config.workspace);
                    ui.horizontal_wrapped(|ui|{
                        if ui.button("Вверх").clicked(){self.file_path=self.file_path.rsplit_once('/').map(|(p,_)|p.to_owned()).unwrap_or_else(||".".into());self.read_files();}
                        if ui.button("Папка проекта").clicked(){self.file_path=self.project().unwrap_or_else(||".".into());self.read_files();}
                        ui.add(egui::TextEdit::singleline(&mut self.file_path).desired_width(ui.available_width().min(360.0)));
                        if ui.button("Открыть").clicked(){self.read_files();}
                    });
                    ui.horizontal_wrapped(|ui|{
                        ui.add(egui::TextEdit::singleline(&mut self.new_project).hint_text("Название новой папки"));
                        if ui.add_enabled(self.rx.is_none()&&!self.file_dirty(),egui::Button::new("Создать папку проекта")).clicked(){let name=self.new_project.trim().to_owned();if name.is_empty()||name.contains(['/', '\\']){self.file_note="Введите одно название папки".into();}else{match workspace::tool(&self.state.config.workspace,&json!({"action":"mkdir","path":name})){Ok(_)=>{self.projects=workspace::projects(&self.state.config.workspace).unwrap_or_default();self.select_project(&name);self.file_path=name;self.read_files();},Err(e)=>self.file_note=e}}}
                    });
                    egui::ScrollArea::vertical().id_salt("file-list").max_height(190.0).show(ui,|ui|{for entry in self.file_entries.clone(){let name=entry["name"].as_str().unwrap_or("");let kind=entry["kind"].as_str().unwrap_or("");if ui.add_sized([ui.available_width(),32.0],egui::Button::new(format!("{}  {}",if kind=="directory"{"Папка"}else{"Файл"},name)).truncate()).clicked(){self.file_path=entry["path"].as_str().map(str::to_owned).unwrap_or_else(||if self.file_path=="."{name.into()}else{format!("{}/{}",self.file_path,name)});self.read_files();}}});
                    let current=self.file_loaded.as_ref().is_some_and(|(root,path,_)|root==&self.state.config.workspace&&path==&self.file_path);
                    if current{
                        ui.horizontal_wrapped(|ui|{
                            ui.add_enabled_ui(self.rx.is_none()&&current,|ui|{ui.checkbox(&mut self.file_editing,"Правка");});
                            if self.file_path.to_lowercase().ends_with(".md"){ui.checkbox(&mut self.file_markdown,"Markdown");}
                            if self.file_dirty(){ui.label("Есть несохранённые изменения");if ui.button("Отменить правку").clicked(){if let Some((_,path,original))=&self.file_loaded{self.file_path=path.clone();self.file_content=original.clone();}self.file_editing=false;self.read_files();}}
                        });
                        if self.file_editing {ui.add_enabled_ui(self.rx.is_none()&&current,|ui|{ui.add(egui::TextEdit::multiline(&mut self.file_content).font(egui::TextStyle::Monospace).desired_rows(6).desired_width(f32::INFINITY));});}
                        else if self.file_markdown&&self.file_path.to_lowercase().ends_with(".md"){let text=self.file_content.clone();self.markdown_raw(ui,"saved-file-preview",&text);}
                        else {let mut text=self.file_content.as_str();ui.add(egui::TextEdit::multiline(&mut text).font(egui::TextStyle::Monospace).desired_rows(6).desired_width(f32::INFINITY));}
                        if self.file_editing && self.file_dirty() {
                            egui::CollapsingHeader::new("Изменения перед сохранением").id_salt("file-edit-diff").default_open(true).show(ui,|ui|self.show_file_diff(ui));
                        }
                        ui.horizontal_wrapped(|ui|{
                            if ui.add_enabled(self.rx.is_none()&&self.file_editing&&current,egui::Button::new("Сохранить файл")).clicked(){self.save_viewed_file();}
                            if ui.button("Показать в Проводнике").clicked(){ match crate::explorer::reveal(&self.state.config.workspace,&self.file_path){Ok(())=>self.file_note="Файл выбран в Проводнике Windows".into(),Err(e)=>self.file_note=e} }
                            if ui.add_enabled(self.rx.is_none()&&self.gateway_browser&&current,egui::Button::new("Предпросмотр в Chromium")).on_disabled_hover_text(if self.rx.is_some(){"Дождитесь завершения текущей задачи"}else{"Нужен подключённый изолированный браузер и открытый файл"}).clicked(){self.preview_saved_file();}
                        });
                        ui.weak("Браузер показывает сохранённую версию файла. Правки автоматически не сохраняются.");
                    }
                    if self.file_loaded.is_some()&&!current{ui.weak("Путь или рабочая папка изменены. Нажмите Открыть, чтобы прочитать файл.");}
                    if ui.add_enabled(self.rx.is_none()&&!self.file_dirty(),egui::Button::new("Переместить в корзину файлов")).clicked(){self.delete_current_file();}
                    ui.label(&self.file_note);
                });
            }
            Panel::Browser => {
                egui::Window::new("Изолированный браузер сайта").open(&mut open).default_width(850.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{ui.label("Собственный Chromium без профиля и входов пользовательского браузера.");ui.label(&self.gateway_status);if let Some(name)=&self.browser_file_preview{ui.label(format!("Локальный предпросмотр: {name}"));ui.weak("Сеть и JavaScript отключены. Показана сохранённая версия файла.");}ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.browser_url).hint_text("Публичный HTTP/HTTPS-адрес").min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).desired_width(ui.available_width().min(480.0)));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Открыть сайт")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.browser_ticket=None;self.browser_image=None;self.browser_file_preview=None;self.gateway("browser",json!({"action":"open","url":self.browser_url}));}});ui.horizontal_wrapped(|ui|{for(label,action)in[("Текст страницы","snapshot"),("HTML / DOM","html"),("Консоль","console"),("Сеть","network"),("Показатели","performance"),("Скриншот","screenshot")]{if ui.add_enabled(self.rx.is_none()&&self.gateway_browser&&!(self.browser_file_preview.is_some()&&matches!(action,"network"|"console")),egui::Button::new(label)).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":action}));}}});ui.collapsing("Ручное действие на странице",|ui|{if self.browser_file_preview.is_some(){ui.weak("Действия и JavaScript недоступны для локального предпросмотра.");return;}ui.label("Действия могут менять данные сайта. Проверьте код или селектор перед применением.");ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.browser_selector).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).hint_text("CSS-селектор кнопки").char_limit(500).desired_width(ui.available_width().min(360.0)));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Подготовить клик")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"propose_click","selector":self.browser_selector}));}});ui.add(egui::TextEdit::multiline(&mut self.browser_script).hint_text("JavaScript для текущей страницы").font(egui::TextStyle::Monospace).char_limit(8000).desired_rows(3).desired_width(f32::INFINITY));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Подготовить JavaScript")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"propose_js","script":self.browser_script}));}if let Some(ticket)=self.browser_ticket.clone(){ui.separator();ui.label("Подготовленное действие:");ui.code(&self.browser_preview);ui.horizontal_wrapped(|ui|{if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Применить это действие")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"apply","ticket":ticket}));}if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Отклонить")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"discard","ticket":ticket}));}});}});egui::ScrollArea::vertical().id_salt("browser-output").max_height(480.0).show(ui,|ui|{if let Some(image)=&self.browser_image{ui.add(egui::Image::new(image).fit_to_exact_size(egui::vec2(ui.available_width().min(750.0),ui.available_width().min(750.0)*0.624)));}ui.add(egui::TextEdit::multiline(&mut self.tool_output).font(egui::TextStyle::Monospace).desired_rows(18).desired_width(f32::INFINITY));});});
            }
            Panel::Run => {
                egui::Window::new("Запуск и проверка проекта").open(&mut open).default_width(760.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{ui.label(format!("Проект: {}",self.project().unwrap_or_else(||"сначала выберите проект".into())));ui.label("Код исполняется в изолированной копии через локальный шлюз инструментов.");ui.label(&self.gateway_status);ui.horizontal_wrapped(|ui|{egui::ComboBox::from_id_salt("runtime").selected_text(&self.run_runtime).show_ui(ui,|ui|{for x in["python","node","typescript","go","rust"]{ui.selectable_value(&mut self.run_runtime,x.into(),x);}});egui::ComboBox::from_id_salt("run-task").selected_text(&self.run_task).show_ui(ui,|ui|{for x in["check","test","script"]{ui.selectable_value(&mut self.run_task,x.into(),x);}});ui.add(egui::TextEdit::singleline(&mut self.run_entry).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).desired_width(ui.available_width()));});if ui.add_enabled(self.rx.is_none()&&self.gateway_runner&&self.project().is_some(),egui::Button::new("Запустить проверку")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("run",json!({"runtime":self.run_runtime,"task":self.run_task,"project":self.project(),"entry":self.run_entry,"args":[]}));}egui::ScrollArea::vertical().max_height(400.0).show(ui,|ui|{ui.add(egui::TextEdit::multiline(&mut self.tool_output).font(egui::TextStyle::Monospace).desired_rows(18).desired_width(f32::INFINITY));});});
            }
            Panel::About => {
                egui::Window::new("Atomic Agent").open(&mut open).default_width(500.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).show(ctx,|ui|{ui.heading("Atomic Agent");ui.label(format!("Нативное приложение на Rust · v{}",env!("CARGO_PKG_VERSION")));ui.label("Интерфейс работает в своём окне, без HTML, WebView и профиля пользовательского браузера.");ui.label("Экосистема MintCandy");ui.horizontal_wrapped(|ui|{for domain in["https://mintcandy.pro","https://mintcandy.ru"]{if ui.button(domain).clicked(){self.browser_url=domain.into();self.panel=Panel::Browser;}}});ui.label("Модель, папка проектов и шлюз инструментов меняются в настройках. Чаты, правила и сессии сохраняются отдельно от файлов приложения.");});
            }
            Panel::None => {}
        }
        if !open {
            self.panel = Panel::None;
        }
        if self.show_snapshot_name {
            let mut visible = true;
            egui::Window::new("Имя сохраняемой сессии")
                .open(&mut visible)
                .default_width(620.0_f32.min(window_width))
                .max_width(window_width)
                .constrain_to(viewport.shrink(16.0))
                .vscroll(true)
                .max_height(window_height)
                .show(ctx, |ui| {
                    if self.rx.is_some() {
                        ui.disable();
                    }
                    ui.add(
                        egui::TextEdit::singleline(&mut self.session_name)
                            .min_size(egui::vec2(0.0, 40.0))
                            .margin(egui::Margin::symmetric(8, 8))
                            .char_limit(100)
                            .desired_width(f32::INFINITY),
                    );
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("Сохранить снимок").clicked() {
                            match state::save_snapshot(&mut self.state, &self.session_name) {
                                Ok(()) => {
                                    self.save();
                                    self.show_snapshot_name = false;
                                }
                                Err(e) => self.notice = e,
                            }
                        }
                        if ui.button("Отмена").clicked() {
                            self.show_snapshot_name = false;
                        }
                    });
                });
            if !visible {
                self.show_snapshot_name = false;
            }
        }
        if let Some(id) = self.confirm_delete.clone() {
            egui::Window::new("Переместить диалог в корзину?")
                .collapsible(false)
                .show(ctx, |ui| {
                    if self.rx.is_some() {
                        ui.disable();
                    }
                    ui.label("Удаляется только чат. Папка проекта и файлы останутся. Диалог можно восстановить в разделе сессий.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("В корзину").clicked() {
                            self.delete_chat(&id);
                            self.confirm_delete = None;
                        }
                        if ui.button("Отмена").clicked() {
                            self.confirm_delete = None;
                        }
                    });
                });
        }
        if let Some(target) = self.confirm_clear_trash.clone() {
            let mut visible = true;
            egui::Window::new("Очистить корзину без возможности восстановления?")
                .open(&mut visible).collapsible(false).default_width(520.0_f32.min(window_width)).max_width(window_width)
                .constrain_to(viewport.shrink(16.0)).show(ctx,|ui| {
                    if self.rx.is_some(){ui.disable();}
                    match &target {
                        TrashClear::Chats(items)=>{ui.label(format!("Из корзины будут удалены {} диалогов. Активные чаты, проекты, правила и снимки сессий сохранятся. Отдельные резервные копии не изменяются.",items.len()));}
                        TrashClear::Projects(root,items)=>{ui.label(format!("Рабочая папка: {root}"));ui.label(format!("Из корзины проектов будут окончательно удалены {} папок со всеми вложенными файлами. Через приложение их восстановить будет нельзя. Действующие проекты и отдельные резервные копии не изменяются.",items.len()));}
                    }
                    ui.label("Для подтверждения введите УДАЛИТЬ:");
                    ui.add(egui::TextEdit::singleline(&mut self.trash_clear_word).desired_width(f32::INFINITY).char_limit(16));
                    ui.horizontal_wrapped(|ui| {
                        if measured("trash-clear-confirm",ui.add_enabled(self.trash_clear_word.trim()=="УДАЛИТЬ",egui::Button::new("Удалить из корзины окончательно"))).clicked(){self.clear_trash();}
                        if ui.button("Отмена").clicked(){self.confirm_clear_trash=None;self.trash_clear_word.clear();}
                    });
                });
            if !visible {
                self.confirm_clear_trash = None;
                self.trash_clear_word.clear();
            }
        }
        if let Some((root, name)) = self.confirm_delete_project.clone() {
            egui::Window::new("Удалить проект в корзину?")
                .collapsible(false)
                .default_width(480.0_f32.min(window_width))
                .max_width(window_width)
                .constrain_to(viewport.shrink(16.0))
                .show(ctx, |ui| {
                    if self.rx.is_some() { ui.disable(); }
                    ui.label(format!("Рабочая папка: {root}"));
                    ui.label(format!("Папка «{name}» со всеми файлами будет перемещена в корзину проектов. Чаты сохранятся отдельно. Восстановление доступно в разделе «Сессии и корзина»."));
                    ui.horizontal_wrapped(|ui| {
                        if measured("project-delete-confirm", ui.button("Переместить проект в корзину")).clicked() {
                            self.remove_project(&root, &name);
                            self.confirm_delete_project = None;
                        }
                        if ui.button("Отмена").clicked() { self.confirm_delete_project = None; }
                    });
                });
        }
    }
}

fn task_action_line(evidence: &task::TaskEvidence) -> String {
    let target = &evidence.target;
    if evidence.state == "error" {
        let context = [evidence.action.as_str(), target.as_str()]
            .into_iter().filter(|value| !value.is_empty()).collect::<Vec<_>>().join(" · ");
        // Evidence contains the API's bounded, translated reason, never raw server HTML.
        let reason: String = evidence.detail.chars().take(256).collect();
        return if reason.is_empty() {
            format!("Ошибка операции · {context}")
        } else {
            format!("Ошибка операции · {context}: {reason}")
        };
    }
    if evidence.tool == "run_project" {
        let (runtime, action) = evidence
            .action
            .split_once('/')
            .unwrap_or((&evidence.action, ""));
        let name = match runtime {
            "python" => "Python",
            "node" => "Node.js",
            "typescript" => "TypeScript",
            "go" => "Go",
            "rust" => "Rust",
            _ => "песочницы",
        };
        if evidence.state == "pending" {
            return format!("Запуск {name}: ожидаю результат");
        }
        if evidence.state == "verified" {
            return format!(
                "{} {name} завершён · exit_code=0",
                if action == "test" {
                    "Запуск тестов"
                } else {
                    "Запуск"
                }
            );
        }
        return format!("Получен результат запуска {name}; нужна проверка");
    }
    let action = match (
        evidence.tool.as_str(),
        evidence.action.as_str(),
        evidence.state.as_str(),
    ) {
        ("filesystem", "write", "pending") => "Подготовлена запись",
        ("filesystem", "delete", "pending") => "Подготовлено удаление",
        ("filesystem", "mkdir", "pending") => "Подготовлено создание папки",
        ("filesystem", "write", "verified") => "Сохранён файл",
        ("filesystem", "delete", "verified") => "Перемещён в корзину",
        ("filesystem", "mkdir", "verified") => "Создана папка",
        ("filesystem", "read", _) => "Прочитан файл",
        ("filesystem", "list", _) => "Прочитан список папки",
        ("filesystem", "write", "observed") => "Свежепроверена прерванная запись",
        ("browser_site", _, _) => "Получены данные браузера",
        ("read_public_page", _, _) => "Прочитана публичная страница",
        _ => "Получен результат инструмента",
    };
    format!("{action} · {target}")
}
fn configure_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::Dark);
    let mut style = egui::Style::default();
    style.visuals = egui::Visuals::dark();
    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.interact_size.y = 40.0;
    style.spacing.text_edit_width = 260.0;
    style.visuals.panel_fill = Color32::from_rgb(25, 26, 27);
    style.visuals.window_fill = Color32::from_rgb(31, 33, 35);
    style.visuals.extreme_bg_color = Color32::from_rgb(32, 34, 36);
    style.visuals.override_text_color = Some(Color32::from_rgb(228, 230, 232));
    // One shape language for buttons, ComboBox/menu rows, editors and list items.
    // Paint-only changes retain the tested 40-point hit targets and compact bounds.
    for widget in [
        &mut style.visuals.widgets.noninteractive,
        &mut style.visuals.widgets.inactive,
        &mut style.visuals.widgets.hovered,
        &mut style.visuals.widgets.active,
        &mut style.visuals.widgets.open,
    ] {
        widget.corner_radius = egui::CornerRadius::same(12);
        widget.expansion = 0.0;
    }
    style.visuals.window_corner_radius = egui::CornerRadius::same(16);
    style.visuals.menu_corner_radius = egui::CornerRadius::same(14);
    style.visuals.window_stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(57, 64, 64));
    style.visuals.widgets.inactive.bg_fill = Color32::from_rgb(43, 46, 49);
    style.visuals.widgets.inactive.weak_bg_fill = Color32::from_rgb(35, 40, 42);
    style.visuals.widgets.inactive.bg_stroke =
        egui::Stroke::new(1.0_f32, Color32::from_rgb(57, 64, 65));
    style.visuals.widgets.hovered.bg_fill = Color32::from_gray(53);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_gray(53);
    style.visuals.widgets.hovered.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_gray(76));
    style.visuals.widgets.active.bg_fill = Color32::from_gray(60);
    style.visuals.widgets.active.weak_bg_fill = Color32::from_gray(60);
    style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_gray(115));
    style.visuals.widgets.open.bg_fill = Color32::from_gray(46);
    style.visuals.widgets.open.weak_bg_fill = Color32::from_gray(46);
    style.visuals.widgets.open.bg_stroke =
        egui::Stroke::new(1.0_f32, Color32::from_rgb(85, 125, 108));
    style.visuals.selection.bg_fill = Color32::from_rgb(46, 66, 61);
    style.visuals.selection.stroke = egui::Stroke::new(1.0_f32, Color32::from_rgb(138, 208, 183));
    style
        .text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
    style
        .text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(14.0));
    style
        .text_styles
        .insert(egui::TextStyle::Heading, egui::FontId::proportional(24.0));
    style
        .text_styles
        .insert(egui::TextStyle::Small, egui::FontId::proportional(11.0));
    ctx.set_style_of(egui::Theme::Dark, style);
}

#[cfg(test)]
mod checkpoint_ui_tests {
    #[test]
    fn error_action_line_includes_reason_without_empty_target_separator() {
        let evidence = task::TaskEvidence {
            tool: "browser_site".into(), action: "html".into(), target: String::new(),
            state: "error".into(), detail: "Сессия Chromium истекла".into(),
            sha256: None, receipt: None,
        };
        assert_eq!(task_action_line(&evidence), "Ошибка операции · html: Сессия Chromium истекла");
    }
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let root =
                std::env::temp_dir().join(format!("candy-checkpoint-ui-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
        fn app(&self, ctx: &egui::Context) -> CandyApp {
            let mut s = State::default();
            s.config.auto_updates = false;
            s.config.setup_complete = true;
            s.config.workspace = self.0.join("projects").to_string_lossy().into();
            s.chats.push(Dialog {
                id: "checkpoint-test".into(),
                title: "Synthetic task".into(),
                messages: vec![Message {
                    role: "user".into(),
                    content: "Проверь локальный SDK без сетевых обращений".into(),
                }],
                project: None,
            });
            s.active = "checkpoint-test".into();
            CandyApp::create(ctx, self.0.join("data"), s, false)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    fn frame(events: Vec<egui::Event>) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(760.0, 520.0),
            )),
            events,
            ..Default::default()
        }
    }
    #[test]
    fn chat_file_open_reads_current_disk_and_preserves_unsaved_buffer() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let root = PathBuf::from(&app.state.config.workspace);
        std::fs::create_dir_all(root.join("project")).unwrap();
        std::fs::create_dir_all(root.join("other")).unwrap();
        std::fs::write(root.join("project/report.md"), "# Fresh report").unwrap();
        std::fs::write(root.join("other/private.txt"), "other project").unwrap();
        app.state.chats[0].project = Some("project".into());
        app.open_file_reference("project/report.md", false);
        assert!(app.panel == Panel::Files);
        assert_eq!(app.file_content, "# Fresh report");
        assert!(!app.file_editing);
        app.file_editing = true;
        app.file_content = "unsaved draft".into();
        app.open_file_reference("project/report.md", false);
        assert_eq!(app.file_content, "unsaved draft");
        assert!(app.notice.contains("Сначала сохраните"));
        app.file_content = "# Fresh report".into();
        app.file_editing = false;
        app.open_file_reference("other/private.txt", false);
        assert_eq!(app.file_content, "# Fresh report");
        assert!(app.notice.contains("недоступен"));
        std::fs::remove_file(root.join("project/report.md")).unwrap();
        app.open_file_reference("project/report.md", false);
        assert!(app.notice.contains("уже удалён"));
        assert!(!root.join("project/report.md").exists());
    }
    #[test]
    fn browser_file_action_requires_available_browser_before_reading() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let root = PathBuf::from(&app.state.config.workspace);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("report.md"), "saved").unwrap();
        app.gateway_browser = false;
        app.open_file_reference("report.md", true);
        assert!(app.file_loaded.is_none());
        assert!(app.notice.contains("подключите браузер"));
        app.gateway_browser = true;
        let (_tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        app.open_file_reference("report.md", true);
        assert!(app.file_loaded.is_none());
        assert!(app.notice.contains("Дождитесь"));
    }
    #[test]
    fn edit_diff_tracks_buffer_without_writing_the_saved_file() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let root = PathBuf::from(&app.state.config.workspace);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("notes.txt"), "old\n").unwrap();
        app.open_file_reference("notes.txt", false);
        app.file_editing = true;
        app.file_content = "new\n".into();
        let _ = ctx.run(frame(vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.show_file_diff(ui));
        });
        let first = app.file_diff_cache.clone().unwrap();
        assert!(first.1.contains("-old"));
        assert!(first.1.contains("+new"));
        app.file_content = "next edit\n".into();
        let _ = ctx.run(frame(vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.show_file_diff(ui));
        });
        let second = app.file_diff_cache.as_ref().unwrap();
        assert_ne!(first.0, second.0);
        assert!(second.1.contains("+next edit"));
        assert_eq!(std::fs::read_to_string(root.join("notes.txt")).unwrap(), "old\n");
        assert!(app.file_dirty());
    }
    #[test]
    fn task_status_follows_latest_user_message_in_conversation() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        app.state.chats[0].messages.push(Message { role:"assistant".into(), content:"Первый ответ".into() });
        app.state.chats[0].messages.push(Message { role:"user".into(), content:"Продолжай проверку".into() });
        let checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        app.state.tasks.insert(app.state.active.clone(), checkpoint);
        let _ = ctx.run(frame(vec![]), |ctx| { app.composer(ctx); app.central(ctx); });
        let user = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("message-user-2"))).unwrap();
        let status = ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("task-status"))).unwrap();
        assert!(status.top() > user.bottom(), "task status must follow the latest user message");
    }
    #[test]
    fn checkpoint_ack_follows_atomic_disk_save_and_survives_reload() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let mut checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        checkpoint.status = TaskStatus::Paused;
        checkpoint.phase = "Нужна свежая проверка файла".into();
        let (tx, rx) = mpsc::channel();
        let (ack, done) = mpsc::channel();
        app.checkpoint_rx = Some((app.state.active.clone(), rx));
        assert!(tx
            .send(api::TaskUpdate {
                task: checkpoint.clone(),
                ack
            })
            .is_ok());
        app.receive_checkpoints();
        assert!(done
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .is_ok());
        let restored = state::load(&app.data).unwrap();
        assert_eq!(restored.tasks.get("checkpoint-test"), Some(&checkpoint));
        assert_eq!(restored.chats[0].messages.len(), 1);
    }
    #[test]
    fn failed_checkpoint_save_cancels_worker_and_never_acks_success() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        let blocker = f.0.join("blocked-data");
        std::fs::write(&blocker, b"fixture").unwrap();
        app.data = blocker;
        let (tx, rx) = mpsc::channel();
        let (ack, done) = mpsc::channel();
        app.checkpoint_rx = Some((app.state.active.clone(), rx));
        assert!(tx
            .send(api::TaskUpdate {
                task: checkpoint,
                ack
            })
            .is_ok());
        app.receive_checkpoints();
        let error = done
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .unwrap_err();
        assert!(error.contains("создание каталога"), "{error}");
        assert!(app.notice.contains(&error));
        assert!(app.cancel.load(Ordering::Relaxed));
        assert!(app.notice.contains("контрольную точку"));
        assert!(app.state.tasks.is_empty());
    }
    #[test]
    fn checkpoint_ack_saves_original_chat_when_another_chat_is_selected() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let original = app.state.active.clone();
        let checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        state::new_dialog(&mut app.state, None).unwrap();
        let selected = app.state.active.clone();
        let (tx, rx) = mpsc::channel();
        let (ack, done) = mpsc::channel();
        app.checkpoint_rx = Some((original.clone(), rx));
        tx.send(api::TaskUpdate {
            task: checkpoint.clone(),
            ack,
        })
        .unwrap();
        app.receive_checkpoints();
        assert!(done
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .is_ok());
        let saved = state::load(&app.data).unwrap();
        assert_eq!(saved.active, selected);
        assert_eq!(saved.tasks.get(&original), Some(&checkpoint));
        assert!(!saved.tasks.contains_key(&selected));
    }
    #[test]
    fn background_task_return_and_save_error_are_visible_in_small_viewport() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let original = app.state.active.clone();
        state::new_dialog(&mut app.state, None).unwrap();
        let (_tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        let (_updates, updates) = mpsc::channel();
        app.checkpoint_rx = Some((original.clone(), updates));
        app.notice = "Не удалось сохранить контрольную точку. Сохранение состояния: атомарная публикация state.json: отказано в доступе (os error 5)".into();
        let _ = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        for key in ["running-task-return", "checkpoint-save-error"] {
            let r = ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new(key)))
                .unwrap();
            assert!(
                r.min.x >= 0.0 && r.min.y >= 0.0 && r.max.x <= 760.0 && r.max.y <= 520.0,
                "{key}: {r:?}"
            );
        }
        let pos = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("running-task-return")))
            .unwrap()
            .center();
        for pressed in [true, false] {
            let _ = ctx.run(
                frame(vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ]),
                |ctx| {
                    app.sidebar(ctx);
                    app.composer(ctx);
                    app.central(ctx);
                },
            );
        }
        assert_eq!(app.state.active, original);
        assert!(app.notice.contains("атомарная публикация"));
    }
    #[test]
    fn stop_reports_pending_cancellation_without_claiming_worker_has_finished() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let (_tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        app.request_stop();
        assert!(app.cancel.load(Ordering::Relaxed));
        assert!(app.rx.is_some());
        assert_eq!(app.status, "Остановка запрошена; ожидаю текущую операцию");
        let _ = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let rect = ctx
            .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("composer-send")))
            .unwrap();
        assert!(rect.max.y <= 520.0);
    }
    #[test]
    fn bound_task_has_one_live_phase_and_terminal_ui_never_displays_stale_waiting() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        app.state.config.provider = "https://example.invalid/v1".into();
        app.state.config.model = "safe-model".into();
        let checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        app.state.tasks.insert(app.state.active.clone(), checkpoint);
        let (_tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        let (_tx, updates) = mpsc::channel();
        app.checkpoint_rx = Some((app.state.active.clone(), updates));
        app.request_stop();
        let output = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let texts = |output: &egui::FullOutput| {
            output
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::epaint::Shape::Text(t) = &s.shape {
                        Some(t.galley.text().to_owned())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(
            texts(&output)
                .matches("Остановка запрошена; ожидаю текущую операцию")
                .count(),
            1
        );
        app.rx = None;
        app.checkpoint_rx = None;
        app.state.tasks.get_mut(&app.state.active).unwrap().status = TaskStatus::Cancelled;
        // Simulate the exact observed stale status field after worker completion.
        let output = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let text = texts(&output);
        assert!(!text.contains("ожидаю текущую операцию"), "{text}");
        assert!(text.contains("Остановлена пользователем"));
        app.status = "Список моделей получен".into();
        assert!(app.header_connection_status().is_none());
        app.status = "Сервер модели недоступен".into();
        assert_eq!(
            app.header_connection_status(),
            Some("Сервер модели недоступен")
        );
    }
    #[test]
    fn live_task_card_shows_recorded_facts_pending_operation_and_model_wait() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let mut checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        let proof = |tool: &str, action: &str, target: &str, state: &str| task::TaskEvidence {
            tool: tool.into(),
            action: action.into(),
            target: target.into(),
            state: state.into(),
            detail: "Фактические metadata инструмента".into(),
            receipt: None,
            sha256: None,
        };
        checkpoint.evidence = vec![
            proof("filesystem", "read", "sdk.py", "observed"),
            proof("run_project", "python/test", "project", "verified"),
        ];
        checkpoint.inflight = Some(proof("filesystem", "write", "REPORT.md", "pending"));
        app.state.tasks.insert(app.state.active.clone(), checkpoint);
        let (_tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        let (_tx, updates) = mpsc::channel();
        app.checkpoint_rx = Some((app.state.active.clone(), updates));
        let output = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let text = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::epaint::Shape::Text(t) = &s.shape {
                    Some(t.galley.text())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "Прочитан файл · sdk.py",
            "Запуск тестов Python завершён · exit_code=0",
            "Подготовлена запись · REPORT.md",
        ] {
            assert!(text.contains(expected), "missing {expected}: {text}");
        }
        assert!(!text.contains("100%"));
        assert!(!text.contains("Модель готовит следующий шаг"));
        app.state.tasks.get_mut(&app.state.active).unwrap().inflight = None;
        let output = ctx.run(frame(vec![]), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        assert!(output.shapes.iter().any(|s|matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text().contains("Модель готовит следующий шаг"))));
    }
    #[test]
    fn review_document_opens_in_files_only_after_fresh_bound_hash_check() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let workspace = PathBuf::from(&app.state.config.workspace);
        std::fs::create_dir(&workspace).unwrap();
        std::fs::write(workspace.join("REPORT.md"), "# Report\nVerified result").unwrap();
        let hash = format!("{:x}", Sha256::digest(b"# Report\nVerified result"));
        let mut checkpoint = TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
        checkpoint.status = TaskStatus::Review;
        checkpoint.evidence.push(task::TaskEvidence {
            tool: "filesystem".into(),
            action: "write".into(),
            target: "REPORT.md".into(),
            state: "verified".into(),
            detail: "Подтверждена запись".into(),
            receipt: None,
            sha256: Some(hash.clone()),
        });
        let id = app.state.active.clone();
        app.state.tasks.insert(id.clone(), checkpoint);
        app.open_task_document(&id, "REPORT.md", &hash).unwrap();
        assert!(app.panel == Panel::Files);
        assert_eq!(app.file_content, "# Report\nVerified result");
        app.panel = Panel::None;
        std::fs::write(workspace.join("REPORT.md"), "changed outside task").unwrap();
        assert!(app
            .open_task_document(&id, "REPORT.md", &hash)
            .unwrap_err()
            .contains("изменился"));
        assert!(app.panel == Panel::None);
        assert_eq!(
            std::fs::read_to_string(workspace.join("REPORT.md")).unwrap(),
            "changed outside task"
        );
    }
    #[test]
    #[cfg(windows)]
    fn checkpoint_disk_ack_waits_for_windows_publish_and_propagates_persistent_lock() {
        use std::os::windows::fs::OpenOptionsExt;
        for persistent in [false, true] {
            let f = Fixture::new();
            let ctx = egui::Context::default();
            let mut app = f.app(&ctx);
            state::save(&app.data, &app.state).unwrap();
            let path = app.data.join("state.json");
            let old = std::fs::read(&path).unwrap();
            let mut reader = Some(
                std::fs::OpenOptions::new()
                    .read(true)
                    .share_mode(3)
                    .open(&path)
                    .unwrap(),
            );
            let release = if persistent {
                None
            } else {
                let reader = reader.take().unwrap();
                Some(std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    drop(reader);
                }))
            };
            // In the persistent branch retain the handle across receive_checkpoints.
            let mut checkpoint =
                TaskCheckpoint::new(&app.state.config, app.active().unwrap()).unwrap();
            checkpoint.phase = "Проверка публикации".into();
            let (tx, rx) = mpsc::channel();
            let (ack, done) = mpsc::channel();
            app.checkpoint_rx = Some((app.state.active.clone(), rx));
            tx.send(api::TaskUpdate {
                task: checkpoint.clone(),
                ack,
            })
            .unwrap();
            app.receive_checkpoints();
            let result = done
                .recv_timeout(std::time::Duration::from_secs(1))
                .unwrap();
            if persistent {
                assert!(result.unwrap_err().contains("атомарная публикация"));
                assert!(app.cancel.load(Ordering::Relaxed));
                assert_eq!(std::fs::read(&path).unwrap(), old);
                assert!(app.state.tasks.is_empty());
            } else {
                assert!(result.is_ok());
                assert_eq!(
                    state::load(&app.data).unwrap().tasks.get("checkpoint-test"),
                    Some(&checkpoint)
                );
            }
            if let Some(release) = release {
                release.join().unwrap();
            }
            drop(reader);
        }
    }
    #[test]
    fn continuation_reuses_goal_but_new_request_never_inherits_it() {
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let app = f.app(&ctx);
        let mut s = app.state.clone();
        let original = TaskCheckpoint::new(&s.config, &s.chats[0]).unwrap();
        s.tasks.insert(s.active.clone(), original.clone());
        s.chats[0].messages.push(Message {
            role: "user".into(),
            content: "Продолжай по задаче".into(),
        });
        let d = s.chats[0].clone();
        assert_eq!(
            request_checkpoint(&mut s, &d, "Продолжай по задаче"),
            Some(Some(original))
        );
        s.chats[0].messages.push(Message {
            role: "user".into(),
            content: "Новая независимая задача".into(),
        });
        let d = s.chats[0].clone();
        assert_eq!(
            request_checkpoint(&mut s, &d, "Новая независимая задача"),
            Some(None)
        );
        assert_eq!(s.tasks[&s.active].request_index, 2);
    }
    #[test]
    fn restarted_and_cancelled_tasks_have_an_interactive_continue_without_autorun() {
        for status in [TaskStatus::Running, TaskStatus::Cancelled] {
            let f = Fixture::new();
            let ctx = egui::Context::default();
            let mut initial = f.app(&ctx);
            let mut t =
                TaskCheckpoint::new(&initial.state.config, initial.active().unwrap()).unwrap();
            t.status = status;
            initial
                .state
                .tasks
                .insert(initial.state.active.clone(), t.clone());
            state::save(&initial.data, &initial.state).unwrap();
            let restored = state::load(&initial.data).unwrap();
            let mut app = CandyApp::create(&ctx, initial.data.clone(), restored, false);
            assert!(app.rx.is_none());
            for _ in 0..3 {
                let _ = ctx.run(frame(vec![]), |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| app.task_panel(ui));
                });
            }
            let rect = ctx
                .data(|d| d.get_temp::<egui::Rect>(egui::Id::new("task-continue")))
                .unwrap();
            assert!(rect.max.x < 760.0 && rect.max.y < 520.0);
            let pos = rect.center();
            for pressed in [true, false] {
                let _ = ctx.run(
                    frame(vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ]),
                    |ctx| {
                        egui::CentralPanel::default().show(ctx, |ui| app.task_panel(ui));
                    },
                );
            }
            // No provider in this synthetic fixture: click requests setup and preserves intent.
            assert_eq!(app.draft, "Продолжай по задаче");
            assert!(app.panel == Panel::Welcome);
            assert!(app.rx.is_none());
            assert_eq!(app.state.tasks[&app.state.active], t);
        }
    }
    #[test]
    fn app_only_warning_is_plain_visible_once_without_empty_model_placeholder() {
        let text="**Проверка действий Atomic Agent:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.\n\n**Сообщение приложения:** Проверьте SDK\\_fixture\\.md\n\n---\n\n**Ответ модели (может содержать неточности):**\n\nМодель не вернула текст";
        let view = evidence_view(text).unwrap();
        assert!(!view.evidence.contains("Сообщение приложения"));
        assert_eq!(
            app_note_text(view.note.unwrap()),
            "Проверьте SDK_fixture.md"
        );
        let f = Fixture::new();
        let ctx = egui::Context::default();
        let mut app = f.app(&ctx);
        let output = ctx.run(frame(vec![]), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| app.markdown(ui, "app-warning", text));
        });
        let visible = output
            .shapes
            .iter()
            .filter_map(|s| {
                if let egui::epaint::Shape::Text(t) = &s.shape {
                    Some(t.galley.text())
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(visible.matches("Проверьте SDK_fixture.md").count(), 1);
        assert!(!visible.contains("Модель не вернула текст"));
        assert!(!visible.contains("Ответ модели"));
    }
}

#[cfg(test)]
mod theme_tests {
    use super::*;
    #[test]
    fn system_light_theme_cannot_override_native_dark_controls() {
        let ctx = egui::Context::default();
        configure_theme(&ctx);
        let input = egui::RawInput {
            system_theme: Some(egui::Theme::Light),
            ..Default::default()
        };
        let _ = ctx.run(input, |ctx| {
            assert_eq!(ctx.theme(), egui::Theme::Dark);
            let style = ctx.style();
            assert!(style.visuals.dark_mode);
            assert!(style.visuals.text_color().r() > 200);
            assert!(style.visuals.widgets.inactive.bg_fill.r() < 80);
            assert!(style.visuals.extreme_bg_color.r() < 80);
            assert!(style.spacing.item_spacing.x >= 10.0);
            assert_eq!(
                style.visuals.widgets.inactive.corner_radius,
                egui::CornerRadius::same(12)
            );
            assert_eq!(
                style.visuals.widgets.hovered.corner_radius,
                egui::CornerRadius::same(12)
            );
            assert_eq!(
                style.visuals.widgets.open.corner_radius,
                egui::CornerRadius::same(12)
            );
            assert!(style.visuals.menu_corner_radius.nw >= 12);
            assert!(style.visuals.window_corner_radius.nw >= 12);
            assert_ne!(
                style.visuals.widgets.inactive.weak_bg_fill,
                style.visuals.widgets.hovered.weak_bg_fill
            );
        });
    }
}
impl eframe::App for CandyApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(ctx);
        self.background(ctx);
        self.sidebar(ctx);
        self.composer(ctx);
        self.central(ctx);
        self.windows(ctx);
        self.capture_links(ctx);
    }
    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.cancel.store(true, Ordering::Relaxed);
        self.receive_checkpoints();
        self.save();
    }
}

#[cfg(test)]
mod first_run_tests {
    use super::*;
    #[test]
    fn screenshot_payload_is_never_serialized_into_visible_tool_output() {
        let encoded="JPEG_BYTES_MARKER".repeat(131072);
        let value=json!({"base64":encoded,"mime":"image/jpeg","session":"test","network":[{"status":200}],"text":"Visible saved text"});
        let displayed=displayed_tool_output(&value);assert!(!displayed.contains("JPEG_BYTES_MARKER"));assert!(!displayed.contains("base64"));assert!(displayed.contains("200"));assert!(displayed.contains("Visible saved text"));
        let mut preview=value.clone();preview["preview_file"]=json!(true);preview["name"]=json!("sample.html");let displayed=displayed_tool_output(&preview);assert!(displayed.contains("sample.html"));assert!(displayed.contains("Visible saved text"));assert!(!displayed.contains("JPEG_BYTES_MARKER"));assert!(displayed.len()<256);
        assert!(value["base64"].as_str().unwrap().len()>1024*1024);
    }
    #[test]
    fn file_viewer_is_readonly_busy_safe_and_browser_uses_saved_bytes() {
        let f=Fixture::new();let mut app=f.app();let root=f.0.join("files");std::fs::create_dir(&root).unwrap();std::fs::write(root.join("note.md"),"# Saved\nOriginal").unwrap();app.state.config.workspace=root.to_string_lossy().into();app.file_path="note.md".into();let(_tx,rx)=mpsc::channel();app.rx=Some(rx);
        app.read_files();assert_eq!(app.file_content,"# Saved\nOriginal");assert!(!app.file_editing);assert!(app.file_loaded.is_some());
        app.file_content="DIRTY BUFFER".into();app.file_editing=true;app.save_viewed_file();assert_eq!(std::fs::read_to_string(root.join("note.md")).unwrap(),"# Saved\nOriginal");
        let payload=saved_preview_payload(&app.state.config.workspace,"note.md").unwrap();assert_eq!(payload["content"],"# Saved\nOriginal");assert_eq!(payload["format"],"text");assert_eq!(payload["name"],"note.md");
        app.file_path=".".into();app.read_files();assert_eq!(app.file_path,"note.md");assert_eq!(app.file_content,"DIRTY BUFFER");assert!(app.file_note.contains("несохранённые"));
        app.rx=None;std::fs::write(root.join("note.md"),"external change").unwrap();app.save_viewed_file();assert_eq!(std::fs::read_to_string(root.join("note.md")).unwrap(),"external change");assert!(app.file_note.contains("изменился"));
        let other=f.0.join("other");std::fs::create_dir(&other).unwrap();std::fs::write(other.join("note.md"),"other root").unwrap();app.state.config.workspace=other.to_string_lossy().into();app.save_viewed_file();assert_eq!(std::fs::read_to_string(other.join("note.md")).unwrap(),"other root");assert!(app.file_note.contains("Папка или путь"));
    }
    #[test]
    fn saved_preview_is_bounded_and_never_resolves_outside_workspace() {
        let f=Fixture::new();let root=f.0.join("files");std::fs::create_dir(&root).unwrap();std::fs::write(f.0.join("outside.txt"),"private").unwrap();let root=root.to_str().unwrap();
        assert!(saved_preview_payload(root,"../outside.txt").is_err());assert!(saved_preview_payload(root,f.0.join("outside.txt").to_str().unwrap()).is_err());
        std::fs::write(PathBuf::from(root).join("page.html"),"<h1>Saved</h1>").unwrap();assert_eq!(saved_preview_payload(root,"page.html").unwrap()["format"],"html");
        std::fs::write(PathBuf::from(root).join("large.txt"),"я".repeat(65537)).unwrap();assert!(saved_preview_payload(root,"large.txt").unwrap_err().contains("128"));
        std::fs::write(PathBuf::from(root).join("escaped.txt"),"\u{1}".repeat(100000)).unwrap();assert!(saved_preview_payload(root,"escaped.txt").unwrap_err().contains("кодирования"));
        assert_eq!(std::fs::read_to_string(f.0.join("outside.txt")).unwrap(),"private");
    }
    #[test]
    fn runtime_startup_preserves_draft_and_failure_or_disconnect_unblocks_ui() {
        let f = Fixture::new();
        let mut app = f.app();
        app.draft = "сохранить черновик".into();
        let (tx, rx) = mpsc::channel();
        app.bootstrap_rx = Some((
            app.state.config.provider.clone(),
            app.state.config.model.clone(),
            rx,
        ));
        app.submit();
        assert_eq!(app.draft, "сохранить черновик");
        assert!(app.rx.is_none());
        tx.send(Err("Проверочная ошибка runtime".into())).unwrap();
        app.poll(&egui::Context::default());
        assert!(app.bootstrap_rx.is_none());
        assert_eq!(app.notice, "Проверочная ошибка runtime");
        assert_eq!(app.draft, "сохранить черновик");
        let (tx, rx) = mpsc::channel();
        app.bootstrap_rx = Some((
            app.state.config.provider.clone(),
            app.state.config.model.clone(),
            rx,
        ));
        drop(tx);
        app.poll(&egui::Context::default());
        assert!(app.bootstrap_rx.is_none());
        assert!(app.notice.contains("прерван"));
    }
    #[test]
    fn successful_runtime_start_does_not_hide_unrelated_save_error() {
        let f = Fixture::new();
        let mut app = f.app();
        let (tx, rx) = mpsc::channel();
        app.bootstrap_rx = Some((
            app.state.config.provider.clone(),
            app.state.config.model.clone(),
            rx,
        ));
        app.notice = "Не удалось сохранить контрольную точку".into();
        app.settings.provider = "https://example.com/v1".into();
        tx.send(Ok("ready".into())).unwrap();
        app.poll(&egui::Context::default());
        assert_eq!(app.notice, "Не удалось сохранить контрольную точку");
        assert!(app.bootstrap_rx.is_none());
    }
    #[test]
    fn absent_runtime_profile_never_starts_docker_and_old_result_cannot_replace_new_provider() {
        let f = Fixture::new();
        let mut app = f.app();
        app.start_local_runtime();
        assert!(app.bootstrap_rx.is_none());
        let (tx, rx) = mpsc::channel();
        app.bootstrap_rx = Some(("http://127.0.0.1:8089/v1".into(), "old".into(), rx));
        app.notice = "keep new provider".into();
        tx.send(Ok("ready".into())).unwrap();
        app.poll(&egui::Context::default());
        assert!(app.bootstrap_rx.is_none());
        assert_eq!(app.notice, "keep new provider");
        assert!(app.catalog_rx.is_none());
    }
    #[test]
    fn trash_clear_requires_phrase_and_snapshot_and_persists_without_other_data_loss() {
        let f = Fixture::new();
        let mut app = f.app();
        app.state.chats = vec![Dialog {
            id: "trash-fixture".into(),
            title: "Temporary".into(),
            ..Dialog::default()
        }];
        app.state.active = "trash-fixture".into();
        app.delete_chat("trash-fixture");
        assert!(app.state.chats.is_empty());
        assert_eq!(app.state.trash.len(), 1);
        let original = app.state.trash.clone();
        let prefs = app.state.prefs.clone();
        app.confirm_clear_trash = Some(TrashClear::Chats(original.clone()));
        app.trash_clear_word = "нет".into();
        app.clear_trash();
        assert_eq!(app.state.trash, original);
        app.state.trash[0].dialog.title = "Changed".into();
        app.trash_clear_word = "УДАЛИТЬ".into();
        app.clear_trash();
        assert_eq!(app.state.trash.len(), 1);
        assert!(app.notice.contains("изменилось"));
        app.confirm_clear_trash = Some(TrashClear::Chats(app.state.trash.clone()));
        app.trash_clear_word = "УДАЛИТЬ".into();
        app.clear_trash();
        assert!(app.state.trash.is_empty());
        assert!(state::load(&app.data).unwrap().trash.is_empty());
        assert_eq!(app.state.prefs, prefs);
        assert!(app.state.snapshots.is_empty());
    }
    #[test]
    fn failed_trash_save_preserves_in_memory_recovery() {
        let f = Fixture::new();
        let mut app = f.app();
        app.state.chats.push(Dialog {
            id: "deleted-dialog".into(),
            title: "Temporary".into(),
            ..Dialog::default()
        });
        app.delete_chat("deleted-dialog");
        let before = app.state.trash.clone();
        let blocker = f.0.join("not-directory");
        std::fs::write(&blocker, b"keep").unwrap();
        app.data = blocker;
        app.confirm_clear_trash = Some(TrashClear::Chats(before.clone()));
        app.trash_clear_word = "УДАЛИТЬ".into();
        app.clear_trash();
        assert_eq!(app.state.trash, before);
        assert!(app.notice.contains("Сохранение"));
    }
    #[test]
    fn file_panel_project_delete_uses_confirmation_even_without_cached_sidebar_entry() {
        let f = Fixture::new();
        let mut app = f.app();
        app.state.config.workspace = f.0.join("projects").to_string_lossy().into();
        workspace::ensure_root(&app.state.config.workspace).unwrap();
        workspace::tool(
            &app.state.config.workspace,
            &json!({"action":"mkdir","path":"uncached"}),
        )
        .unwrap();
        app.projects.clear();
        app.file_path = "uncached".into();
        app.delete_current_file();
        assert_eq!(
            app.confirm_delete_project,
            Some((app.state.config.workspace.clone(), "uncached".into()))
        );
        assert!(f.0.join("projects/uncached").is_dir());
        assert!(workspace::trashed_projects(&app.state.config.workspace)
            .unwrap()
            .is_empty());
    }
    #[test]
    fn project_delete_confirmation_cannot_follow_workspace_change() {
        let f = Fixture::new();
        let mut app = f.app();
        let a = f.0.join("workspace-a").to_string_lossy().into_owned();
        let b = f.0.join("workspace-b").to_string_lossy().into_owned();
        for root in [&a, &b] {
            workspace::ensure_root(root).unwrap();
            workspace::tool(root, &json!({"action":"mkdir","path":"same-project"})).unwrap();
        }
        app.state.config.workspace = b.clone();
        app.remove_project(&a, "same-project");
        assert!(app.notice.contains("изменилась"));
        assert!(workspace::project_available(&a, "same-project").is_ok());
        assert!(workspace::project_available(&b, "same-project").is_ok());
        assert!(workspace::trashed_projects(&a).unwrap().is_empty());
        assert!(workspace::trashed_projects(&b).unwrap().is_empty());
    }
    #[test]
    fn project_deletion_removes_folder_and_sidebar_but_preserves_chats_and_recovers() {
        let f = Fixture::new();
        let mut app = f.app();
        app.state.config.workspace = f.0.join("projects").to_string_lossy().into();
        workspace::ensure_root(&app.state.config.workspace).unwrap();
        workspace::tool(
            &app.state.config.workspace,
            &json!({"action":"mkdir","path":"project"}),
        )
        .unwrap();
        workspace::tool(
            &app.state.config.workspace,
            &json!({"action":"write","path":"project/keep.txt","content":"original"}),
        )
        .unwrap();
        app.projects = vec!["project".into()];
        app.select_project("project");
        app.save();
        let chats = serde_json::to_value(&app.state.chats).unwrap();
        let (tx, rx) = mpsc::channel();
        app.rx = Some(rx);
        app.remove_project(&app.state.config.workspace.clone(), "project");
        assert!(app.projects.contains(&"project".into()));
        app.rx = None;
        drop(tx);
        app.remove_project(&app.state.config.workspace.clone(), "project");
        assert!(!app.projects.contains(&"project".into()));
        assert!(!f.0.join("projects/project").exists());
        assert_eq!(serde_json::to_value(&app.state.chats).unwrap(), chats);
        app.draft = "Продолжай по задаче".into();
        app.submit();
        assert!(app.rx.is_none());
        assert_eq!(app.draft, "Продолжай по задаче");
        assert!(app.notice.contains("в корзине"));
        let loaded = state::load(&app.data).unwrap();
        let mut again =
            CandyApp::create(&egui::Context::default(), app.data.clone(), loaded, false);
        assert!(again.projects.is_empty());
        let (id, name) = workspace::trashed_projects(&again.state.config.workspace)
            .unwrap()
            .remove(0);
        again.recover_project(&id, &name);
        assert_eq!(again.projects, vec!["project"]);
        assert_eq!(
            std::fs::read(f.0.join("projects/project/keep.txt")).unwrap(),
            b"original"
        );
        assert_eq!(serde_json::to_value(&again.state.chats).unwrap(), chats);
    }
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("candy-first-run-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&p).unwrap();
            Self(p)
        }
        fn app(&self) -> CandyApp {
            let mut s = State::default();
            s.config.auto_updates = false;
            CandyApp::create(
                &egui::Context::default(),
                self.0.join("native-data"),
                s,
                false,
            )
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            if self.0.parent() == Some(std::env::temp_dir().as_path())
                && self
                    .0
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("candy-first-run-")
            {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
    }
    #[test]
    fn empty_install_preserves_draft_without_a_failed_chat_request() {
        let f = Fixture::new();
        let mut app = f.app();
        assert!(app.panel == Panel::Welcome);
        assert!(app.state.config.provider.is_empty());
        assert!(app.state.config.gateway.is_empty());
        assert!(app.catalog_rx.is_none());
        assert!(app.rx.is_none());
        app.draft = "сохрани этот текст".into();
        app.submit();
        assert_eq!(app.draft, "сохрани этот текст");
        assert!(app.state.chats.is_empty());
        assert!(!app.data.join("state.json").exists());
        assert!(app.welcome_connect);
    }
    #[test]
    fn gguf_connection_effects_preserve_config_when_transactional_save_fails(){
        let f=Fixture::new();let mut app=f.app();
        app.state.config.provider="http://127.0.0.1:8089/v1".into();app.state.config.model="previous-model".into();app.settings=app.state.config.clone();app.gguf_origin=Some(app.state.config.clone());
        let blocked=f.0.join("ordinary-file");std::fs::write(&blocked,b"KEEP").unwrap();app.data=blocked.clone();
        let before=serde_json::to_value(&app.state.config).unwrap();
        app.accept_gguf_effect(crate::gguf_panel::Connection::Ready{provider:"http://127.0.0.1:8097/v1".into(),model:crate::gguf_runtime::MODEL_ID.into()});
        assert_eq!(serde_json::to_value(&app.state.config).unwrap(),before);assert_eq!(serde_json::to_value(&app.settings).unwrap(),before);assert!(app.catalog_rx.is_none());assert!(app.status.contains("не сохранено"));
        app.state.config.provider="http://127.0.0.1:8097/v1".into();app.state.config.model=crate::gguf_runtime::MODEL_ID.into();app.settings=app.state.config.clone();let before=serde_json::to_value(&app.state.config).unwrap();
        app.accept_gguf_effect(crate::gguf_panel::Connection::Stopped{provider:app.state.config.provider.clone(),model:app.state.config.model.clone()});
        assert_eq!(serde_json::to_value(&app.state.config).unwrap(),before);assert_eq!(std::fs::read(&blocked).unwrap(),b"KEEP");
    }
    #[test]
    fn gguf_load_cannot_override_new_saved_or_draft_credential_file(){
        for saved_change in [false,true] {
            let f=Fixture::new();let mut app=f.app();
            app.state.config.provider="http://127.0.0.1:8089/v1".into();app.state.config.model="previous-model".into();app.state.config.api_key_file="previous-key-file".into();app.settings=app.state.config.clone();app.gguf_origin=Some(app.state.config.clone());
            app.settings.api_key_file="new-key-file".into();if saved_change {app.state.config.api_key_file="new-key-file".into();}
            let before=serde_json::to_value(&app.state.config).unwrap();
            app.accept_gguf_effect(crate::gguf_panel::Connection::Ready{provider:"http://127.0.0.1:8097/v1".into(),model:crate::gguf_runtime::MODEL_ID.into()});
            assert_eq!(serde_json::to_value(&app.state.config).unwrap(),before);assert_eq!(app.settings.api_key_file,"new-key-file");assert!(app.catalog_rx.is_none());assert!(!app.data.join("state.json").exists());assert!(app.notice.contains("не переключалась"));
        }
    }
    #[test]
    fn files_only_is_persistent_and_does_not_invent_a_provider() {
        let f = Fixture::new();
        let mut app = f.app();
        app.choose_files_only();
        assert!(app.panel == Panel::None);
        let restored = state::load(&app.data).unwrap();
        assert!(restored.config.setup_complete);
        assert!(restored.config.provider.is_empty() && restored.config.model.is_empty());
        let again = CandyApp::create(&egui::Context::default(), app.data.clone(), restored, false);
        assert!(again.panel == Panel::None);
        assert!(!again.gateway_browser && !again.gateway_runner);
    }
    #[test]
    fn existing_provider_choices_skip_setup_without_migration_loss() {
        let f = Fixture::new();
        let mut s = State::default();
        s.config=serde_json::from_value(json!({"provider":"https://example.invalid/v1","model":"existing-model","gateway":"","temperature":0.4})).unwrap();
        s.prefs.rules = "existing rules".into();
        let app = CandyApp::create(&egui::Context::default(), f.0.join("data"), s, false);
        assert!(app.panel == Panel::None);
        assert!(app.state.config.setup_complete);
        assert_eq!(app.state.config.model, "existing-model");
        assert_eq!(app.state.prefs.rules, "existing rules");
        assert_eq!(app.state.config.temperature, 0.4);
    }
    #[test]
    fn late_catalog_cannot_change_another_provider_or_lock_settings() {
        let f = Fixture::new();
        let mut app = f.app();
        let mut old = Config::default();
        old.provider = "https://old.invalid/v1".into();
        app.settings.provider = "https://new.invalid/v1".into();
        app.catalog_generation = 2;
        app.accept_catalog(2, old, Ok(vec!["old-model".into()]));
        assert!(app.models.is_empty());
        let new = app.settings.clone();
        app.accept_catalog(1, new.clone(), Ok(vec!["old-generation".into()]));
        assert!(app.models.is_empty());
        app.accept_catalog(2, new.clone(), Ok(vec!["new-model".into()]));
        assert_eq!(app.settings.model, "new-model");
        assert!(app.catalog_matches(&new));
        app.settings.provider = "https://third.invalid/v1".into();
        assert!(!app.catalog_matches(&app.settings));
        let (_tx, rx) = mpsc::channel();
        app.catalog_rx = Some(rx);
        assert!(app.rx.is_none());
    }
    #[test]
    fn failed_setup_save_does_not_claim_success() {
        let f = Fixture::new();
        let mut app = f.app();
        let blocker = f.0.join("file-instead-of-data-dir");
        std::fs::write(&blocker, b"fixture").unwrap();
        app.data = blocker;
        app.choose_files_only();
        assert!(!app.state.config.setup_complete);
        assert!(app.panel == Panel::Welcome);
        assert!(!app.notice.contains("Файлы и сессии доступны"));
    }
    #[test]
    fn unverified_gateway_does_not_enable_tools() {
        let f = Fixture::new();
        let mut app = f.app();
        app.state.config.gateway = "http://127.0.0.1:9".into();
        app.gateway("browser", json!({"action":"snapshot"}));
        assert!(app.rx.is_none());
        assert!(app.tool_output.contains("Подключите локальный шлюз"));
    }
    #[test]
    fn welcome_and_settings_render_while_catalog_is_pending() {
        let f = Fixture::new();
        let mut app = f.app();
        let (_tx, rx) = mpsc::channel();
        app.catalog_rx = Some(rx);
        let ctx = egui::Context::default();
        for panel in [Panel::Welcome, Panel::Settings] {
            app.panel = panel;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 640.0),
                )),
                ..Default::default()
            };
            let output = ctx.run(input, |ctx| app.windows(ctx));
            assert!(!output.shapes.is_empty());
            assert!(ctx.used_rect().width() <= 1001.0, "setup window overflow");
            assert!(app.rx.is_none());
        }
    }
}

#[cfg(test)]
mod compact_layout_tests {
    use super::*;
    #[test]
    fn compact_busy_status_is_anchored_when_streamed_answer_grows() {
        let ctx=egui::Context::default();let mut app=app(&ctx);let(_tx,rx)=mpsc::channel();app.rx=Some(rx);app.stream_dialog=Some(app.state.active.clone());let mut before:Option<f32>=None;
        for text in ["Short text".to_owned(),"Long streamed paragraph. ".repeat(300)] {
            app.stream_text=text;
            for _ in 0..3{let _=ctx.run(input(1280.0,820.0),|ctx|{app.sidebar(ctx);app.composer(ctx);app.central(ctx);});}
            let row=rect(&ctx,"composer-busy-status");assert!(row.height()<=26.0,"{row:?}");if let Some(previous)=before{assert!((row.top()-previous).abs()<1.0,"status moved with answer");}before=Some(row.top());
        }
    }
    const DELIMITER: &str = "\n\n---\n\n**Ответ модели (может содержать неточности):**\n\n";
    fn ledger(errors: usize) -> String {
        format!("**Журнал инструментов Atomic Agent**\n\nПодтверждённые изменения файлов: 1. Завершённые запуски: 0. Чтение данных: 1. Ошибки/отказы: {}.\n\n{}",errors,"- Файлы: чтение: проверено\n".repeat(40))
    }
    fn app(ctx: &egui::Context) -> CandyApp {
        let mut s = State::default();
        s.config.auto_updates = false;
        s.config.setup_complete = true;
        CandyApp::create(ctx, PathBuf::from("unused-layout-data"), s, false)
    }
    #[test]
    fn live_answer_renders_before_completion_without_mutating_history_or_other_chat() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        app.state.active = "stream-test".into();
        app.state.chats = vec![Dialog { id: "stream-test".into(), title: "Stream test".into(), messages: vec![Message {role:"user".into(),content:"Explain a local function".into()}], ..Dialog::default() }];
        let before = app.state.chats.clone();
        let (tx, rx) = mpsc::channel();
        let (_pending, reply_rx) = mpsc::channel();
        app.rx = Some(reply_rx);
        app.stream_rx = Some(rx);
        app.stream_dialog = Some("stream-test".into());
        tx.send(crate::streaming::Update::Start).unwrap();
        tx.send(crate::streaming::Update::Text("Partial visible code: `value.strip()`".into())).unwrap();
        app.receive_stream();
        assert!(app.stream_visible());
        assert_eq!(app.state.chats, before);
        for _ in 0..3 { let _ = ctx.run(input(1000.0,720.0), |ctx| {app.sidebar(ctx);app.composer(ctx);app.central(ctx);}); }
        assert!(rect(&ctx,"live-answer").height()>10.0);
        assert!(app.rx.is_some());
        app.state.active = "another-chat".into();
        assert!(!app.stream_visible());
        tx.send(crate::streaming::Update::Start).unwrap();
        tx.send(crate::streaming::Update::Text("Next response".into())).unwrap();
        app.receive_stream();
        assert_eq!(app.stream_text,"Next response");
        assert_eq!(app.state.chats,before);
    }
    fn input(width: f32, height: f32) -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, height),
            )),
            ..Default::default()
        }
    }
    fn dpi_input(width: f32, height: f32, dpi: f32) -> egui::RawInput {
        let mut raw = input(width, height);
        raw.viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(dpi);
        raw
    }
    fn rect(ctx: &egui::Context, key: &str) -> egui::Rect {
        ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(key)))
            .unwrap()
    }
    #[test]
    fn evidence_presentation_splits_only_the_first_anchored_delimiter() {
        let nested = format!(
            "Модель цитирует **Журнал инструментов Atomic Agent**{}это часть её текста",
            DELIMITER
        );
        let raw = format!("{}{}{}", ledger(2), DELIMITER, nested);
        let view = evidence_view(&raw).unwrap();
        assert_eq!(view.model, nested);
        assert!(view.warning && view.summary.contains("Ошибки: 2"));
        assert!(evidence_view(&format!("Цитата: {}", raw)).is_none());
        assert!(evidence_view(&format!("Обычный ответ{}text", DELIMITER)).is_none());
        let mut note = ledger(0);
        note.push_str("\n\n**Сообщение приложения:** HTTP 500");
        let noted = format!("{}{}text", note, DELIMITER);
        assert!(evidence_view(&noted).unwrap().warning);
        let no_tools=format!("**Проверка действий Atomic Agent:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.{}Обычный ответ",DELIMITER);
        let view = evidence_view(&no_tools).unwrap();
        assert_eq!(view.summary, "Без действий");
        assert!(!view.warning);
    }
    #[test]
    fn application_failure_summary_stays_visible_outside_collapsed_journal() {
        let text="**Журнал инструментов Atomic Agent**\n\nПодтверждённые изменения файлов: 0. Завершённые запуски: 0. Чтение данных: 5. Ошибки/отказы: 1.\n\n- Ошибка браузера\n\n**Итог приложения**\n\nЗадача не завершена. Сохранение отчёта не подтверждено.\n\n**Сообщение приложения:** Нет новых данных";
        let view=evidence_view(text).unwrap();
        assert!(view.warning);
        assert!(view.evidence.contains("Ошибка браузера"));
        assert!(!view.evidence.contains("Итог приложения"));
        assert!(view.model.starts_with("**Итог приложения**"));
        assert!(view.model.contains("не подтверждено"));
        assert!(view.note.is_none());
        assert!(evidence_view(&format!("Цитата: {text}")).is_none());
    }
    #[test]
    fn historical_candy_messages_still_render_without_rewriting_history() {
        let old = format!("{}{}старый ответ", ledger(0).replace("Atomic Agent", "Candy"), DELIMITER);
        assert_eq!(evidence_view(&old).unwrap().model, "старый ответ");
        let summary = "**Проверенные файлы Candy**\n\nREPORT.md сохранён.";
        let generated = format!("{}\n\n{}", summary, ledger(0).replace("Atomic Agent", "Candy"));
        assert_eq!(evidence_view(&generated).unwrap().model, summary);
        let no_tools = format!("**Проверка действий Candy:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.{}старый ответ", DELIMITER);
        assert_eq!(evidence_view(&no_tools).unwrap().summary, "Без действий");
    }
    #[test]
    fn verified_artifact_summary_keeps_trailing_journal_collapsed() {
        let summary = "**Проверенные файлы Atomic Agent**\n\nREPORT.md сохранён и прочитан.";
        let raw = format!("{}\n\n{}", summary, ledger(0));
        let view = evidence_view(&raw).unwrap();
        assert_eq!(view.model, summary);
        assert!(view.evidence.starts_with("**Журнал инструментов Atomic Agent**"));
        assert_eq!(view.summary, "Действия · операций: 2");
        assert!(!view.warning);
        assert!(evidence_view(&format!("Цитата: {}",raw)).is_none());
    }
    #[test]
    fn evidence_is_collapsed_but_error_badge_is_visible() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let text = format!("{}{}Текст модели", ledger(3), DELIMITER);
        let mut height = 0.0;
        let mut visible = String::new();
        for _ in 0..3 {
            let output = ctx.run(input(760.0, 520.0), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let start = ui.cursor().min.y;
                    app.markdown(ui, "evidence-test", &text);
                    height = ui.cursor().min.y - start;
                });
            });
            visible = output
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::epaint::Shape::Text(t) = &s.shape {
                        Some(t.galley.text())
                    } else {
                        None
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
        }
        assert!(
            height < 150.0,
            "collapsed evidence consumed {height} points"
        );
        assert!(visible.contains("Ошибки: 3"));
        assert!(!visible.contains("Файлы: чтение: проверено"));
        assert!(visible.contains("Текст модели"));
    }
    #[test]
    fn compact_controls_are_aligned_visible_and_composer_is_bounded() {
        for (width, height) in [
            (760.0, 520.0),
            (1000.0, 640.0),
            (1280.0, 820.0),
            (1680.0, 1000.0),
        ] {
            for dpi in [1.0, 1.5] {
                let ctx = egui::Context::default();
                let mut app = app(&ctx);
                app.draft = "длинная строка проекта\n".repeat(30);
                let mut composer_height = 0.0;
                for _ in 0..3 {
                    let _ = ctx.run(dpi_input(width, height, dpi), |ctx| {
                        app.sidebar(ctx);
                        app.composer(ctx);
                        composer_height = height - ctx.available_rect().max.y;
                        app.central(ctx);
                    });
                }
                assert!(
                    composer_height < 240.0,
                    "composer too tall at {width} {dpi}: {composer_height}"
                );
                let controls = [
                    "composer-agent",
                    "composer-model",
                    "composer-send",
                    "sidebar-settings",
                    "sidebar-sessions",
                    "sidebar-about",
                    "header-tools",
                ];
                for key in controls {
                    let r = rect(&ctx, key);
                    let hit = rect(&ctx, &format!("{key}/interact"));
                    assert!(r.height() >= 39.9, "short {key}: {r:?}");
                    assert!(
                        r.min.x >= 0.0
                            && r.max.x <= width + 1.0
                            && r.min.y >= 0.0
                            && r.max.y <= height + 1.0,
                        "outside viewport {key}: {r:?}"
                    );
                    assert!(
                        hit.height() >= r.height() - 1.0,
                        "clipped {key}: {r:?} / {hit:?}"
                    );
                }
                let agent = rect(&ctx, "composer-agent");
                let model = rect(&ctx, "composer-model");
                let send = rect(&ctx, "composer-send");
                assert!((agent.height() - model.height()).abs() < 1.1);
                assert!((model.height() - send.height()).abs() < 1.1);
                assert!((agent.center().y - model.center().y).abs() < 1.1);
                assert!((model.center().y - send.center().y).abs() < 1.1);
                assert!(agent.max.x <= model.min.x + 1.0 && model.max.x <= send.min.x + 1.0);
            }
        }
    }
    #[test]
    fn message_paragraphs_chat_rows_and_context_header_are_left_aligned() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        let paragraph = "Длинная первая строка пользовательского сообщения\nКороткая строка";
        app.state.chats = vec![
            Dialog {
                id: "alignment".into(),
                title: "Заголовок чата".into(),
                project: Some("project".into()),
                messages: vec![Message {
                    role: "user".into(),
                    content: paragraph.into(),
                }],
            },
            Dialog {
                id: "inactive".into(),
                title: "Неактивный чат".into(),
                ..Dialog::default()
            },
        ];
        app.state.active = "alignment".into();
        let mut output = egui::FullOutput::default();
        let mut central_left = 0.0;
        for _ in 0..3 {
            output = ctx.run(input(1280.0, 820.0), |ctx| {
                app.sidebar(ctx);
                central_left = ctx.available_rect().left();
                app.composer(ctx);
                app.central(ctx);
            });
        }
        let shape = |text: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| {
                    if let egui::epaint::Shape::Text(t) = &s.shape {
                        (t.galley.text() == text).then_some(t)
                    } else {
                        None
                    }
                })
                .unwrap()
        };
        let bubble = shape(paragraph);
        assert_eq!(bubble.galley.job.halign, egui::Align::Min);
        assert!(bubble.galley.rows.len() >= 2);
        assert!(
            (bubble.galley.rows[0].rect.left() - bubble.galley.rows.last().unwrap().rect.left())
                .abs()
                < 1.0,
            "paragraph text is right aligned"
        );
        let row = rect(&ctx, "chat-row-inactive");
        let text = shape("Неактивный чат");
        assert!(
            (text.pos.x - row.left() - 8.0).abs() < 2.0,
            "inactive text centered: {row:?}/{:?}",
            text.pos
        );
        let header = shape("project / Заголовок чата");
        assert!(
            header.pos.x <= central_left + 22.0,
            "context header centered: {:?}/{central_left}",
            header.pos
        );
        assert!(
            rect(&ctx, "message-user-0").right() > central_left + 700.0,
            "bubble itself should remain on the right"
        );
    }
    #[test]
    fn icon_controls_expose_russian_accessibility_names_including_disabled_tools() {
        for busy in [false, true] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut app = app(&ctx);
            app.state.config.provider = "https://example.invalid/v1".into();
            app.state.config.model = "safe-model".into();
            if busy {
                let (_tx, rx) = mpsc::channel();
                app.rx = Some(rx);
            }
            let output = ctx.run(input(1280.0, 820.0), |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
            let update = output.platform_output.accesskit_update.unwrap();
            let names: Vec<_> = update
                .nodes
                .iter()
                .filter(|(_, node)| node.role() == egui::accesskit::Role::Button)
                .filter_map(|(_, node)| node.label())
                .collect();
            for name in [
                "Браузер сайта",
                "Запуск кода",
                "О Atomic Agent",
                "Инструменты и сессия",
                "Инструменты чата",
                if busy {
                    "Остановить задачу"
                } else {
                    "Отправить сообщение"
                },
            ] {
                assert!(names.contains(&name), "missing AX button {name}: {names:?}");
            }
            assert!(
                !names
                    .iter()
                    .any(|name| name.chars().any(|c| ('\u{e000}'..='\u{f8ff}').contains(&c))),
                "raw private-use glyph leaked into AX name: {names:?}"
            );
        }
    }
    #[test]
    fn flat_sidebar_and_centered_composer_keep_real_actions_when_collapsed() {
        for (width, height) in [(760.0, 520.0), (1280.0, 820.0), (1680.0, 1000.0)] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            app.state.chats.push(Dialog {
                id: "flat-chat".into(),
                title: "Короткий чат".into(),
                messages: vec![
                    Message {
                        role: "user".into(),
                        content: "Короткое сообщение".into(),
                    },
                    Message {
                        role: "assistant".into(),
                        content: "Обычный ответ без повторного заголовка".into(),
                    },
                ],
                project: None,
            });
            app.state.active = "flat-chat".into();
            let mut central = egui::Rect::NOTHING;
            for _ in 0..2 {
                let _ = ctx.run(input(width, height), |ctx| {
                    app.sidebar(ctx);
                    central = ctx.available_rect();
                    app.composer(ctx);
                    app.central(ctx);
                });
            }
            assert!((rect(&ctx, "chat-row-flat-chat").height() - 32.0).abs() < 1.0);
            let composer = rect(&ctx, "composer-container");
            assert!(composer.width() <= 761.0, "{composer:?}");
            assert!(
                (composer.center().x - central.center().x).abs() < 2.0,
                "composer not centered: {composer:?}/{central:?}"
            );
            let bubble = rect(&ctx, "message-user-0");
            assert!(
                bubble.width() < composer.width() && bubble.max.x <= width - 10.0,
                "{bubble:?}"
            );
            let before = composer.width();
            let toggle = rect(&ctx, "sidebar-toggle").center();
            for pressed in [true, false] {
                let mut raw = input(width, height);
                raw.events = vec![
                    egui::Event::PointerMoved(toggle),
                    egui::Event::PointerButton {
                        pos: toggle,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ];
                let _ = ctx.run(raw, |ctx| {
                    app.sidebar(ctx);
                    app.composer(ctx);
                    app.central(ctx);
                });
            }
            assert!(!app.sidebar_open);
            let _ = ctx.run(input(width, height), |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
            assert!(rect(&ctx, "composer-container").width() >= before);
            for key in [
                "sidebar-settings",
                "sidebar-sessions",
                "sidebar-about",
                "composer-tools",
                "composer-send",
            ] {
                let r = rect(&ctx, key);
                assert!(
                    r.min.x >= 0.0 && r.max.x <= width && r.max.y <= height,
                    "{key}: {r:?}"
                );
            }
            assert_eq!(app.state.active, "flat-chat");
            assert!(app.confirm_delete.is_none());
        }
    }
    #[test]
    fn chat_delete_is_available_in_row_menu_without_a_permanent_delete_button() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        app.state.chats.push(Dialog {
            id: "row-menu".into(),
            title: "Локальный чат".into(),
            ..Dialog::default()
        });
        let output = ctx.run(input(760.0, 520.0), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        assert!(!output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text()=="×")));
        let pos = rect(&ctx, "chat-row-row-menu").center();
        for pressed in [true, false] {
            let mut raw = input(760.0, 520.0);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Secondary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            let _ = ctx.run(raw, |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
        }
        // Popup layout is positioned after its first measurement frame.
        let _ = ctx.run(input(760.0, 520.0), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let pos = rect(&ctx, "chat-delete-menu").center();
        for pressed in [true, false] {
            let mut raw = input(760.0, 520.0);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            let _ = ctx.run(raw, |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
        }
        assert_eq!(app.confirm_delete.as_deref(), Some("row-menu"));
        assert_eq!(
            app.state.chats.len(),
            1,
            "opening delete confirmation must not delete data"
        );
    }
    #[test]
    fn recent_chat_more_menu_opens_the_same_delete_confirmation() {
        let ctx = egui::Context::default();
        let mut app = app(&ctx);
        app.state.chats.push(Dialog {
            id: "row-menu".into(),
            title: "Локальный чат".into(),
            ..Dialog::default()
        });
        let output = ctx.run(input(760.0, 520.0), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        assert!(!output
            .shapes
            .iter()
            .any(|s| matches!(&s.shape,egui::epaint::Shape::Text(t) if t.galley.text()=="×")));
        let pos = rect(&ctx, "chat-more-row-menu").center();
        for pressed in [true, false] {
            let mut raw = input(760.0, 520.0);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            let _ = ctx.run(raw, |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
        }
        // Popup layout is positioned after its first measurement frame.
        let _ = ctx.run(input(760.0, 520.0), |ctx| {
            app.sidebar(ctx);
            app.composer(ctx);
            app.central(ctx);
        });
        let pos = rect(&ctx, "chat-delete-menu").center();
        for pressed in [true, false] {
            let mut raw = input(760.0, 520.0);
            raw.events = vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ];
            let _ = ctx.run(raw, |ctx| {
                app.sidebar(ctx);
                app.composer(ctx);
                app.central(ctx);
            });
        }
        assert_eq!(app.confirm_delete.as_deref(), Some("row-menu"));
        assert_eq!(
            app.state.chats.len(),
            1,
            "opening delete confirmation must not delete data"
        );
    }
    #[test]
    fn settings_save_is_visible_without_scrolling_at_all_supported_sizes() {
        for (width, height) in [(760.0, 520.0), (1000.0, 640.0), (1280.0, 820.0)] {
            for dpi in [1.0, 1.5] {
                let ctx = egui::Context::default();
                let mut app = app(&ctx);
                app.panel = Panel::Settings;
                app.settings.provider = "https://example.invalid/v1/".repeat(15);
                for _ in 0..3 {
                    let _ = ctx.run(dpi_input(width, height, dpi), |ctx| app.windows(ctx));
                }
                assert!(
                    (rect(&ctx, "settings-provider").height()
                        - rect(&ctx, "settings-save").height())
                    .abs()
                        < 1.1
                );
                for key in ["settings-save", "settings-refresh", "settings-provider"] {
                    let r = rect(&ctx, key);
                    let hit = rect(&ctx, &format!("{key}/interact"));
                    assert!(r.height() >= 39.9, "short {key}: {r:?}");
                    assert!(
                        r.max.x <= width - 1.0
                            && r.max.y <= height - 1.0
                            && r.min.x >= 0.0
                            && r.min.y >= 0.0,
                        "offscreen {key} {width} {dpi}: {r:?}"
                    );
                    assert!(
                        hit.height() >= r.height() - 1.0,
                        "not fully interactive {key} {r:?}/{hit:?}"
                    );
                }
            }
        }
    }
    #[test]
    fn first_frame_busy_long_notice_and_long_draft_remain_interactive() {
        for (width, height) in [(760.0, 520.0), (1000.0, 640.0), (1280.0, 820.0)] {
            for mode in ["auto", "manual", "read-only"] {
                for dpi in [1.0, 1.5] {
                    let ctx = egui::Context::default();
                    let mut app = app(&ctx);
                    app.state.prefs.mode = mode.into();
                    app.notice = "Ошибка проверки очень длинного проекта: ".repeat(150);
                    let notice = app.notice.clone();
                    app.draft = "текст проекта и длинный ввод\n".repeat(80);
                    let (_tx, rx) = mpsc::channel();
                    app.rx = Some(rx);
                    for frame in 0..3 {
                        let _ = ctx.run(dpi_input(width, height, dpi), |ctx| {
                            app.sidebar(ctx);
                            app.composer(ctx);
                            app.central(ctx);
                        });
                        for key in [
                            "composer-agent",
                            "composer-model",
                            "composer-send",
                            "composer-notice",
                            "sidebar-about",
                        ] {
                            let r = rect(&ctx, key);
                            let hit = rect(&ctx, &format!("{key}/interact"));
                            assert!(
                                r.min.x >= 0.0
                                    && r.min.y >= 0.0
                                    && r.max.x <= width + 1.0
                                    && r.max.y <= height + 1.0,
                                "{mode}, {dpi}, frame{frame}, {key}: {r:?}"
                            );
                            assert!(
                                hit.height() >= r.height() - 1.0,
                                "clipped {key} {r:?}/{hit:?}"
                            );
                        }
                        assert_eq!(
                            app.notice, notice,
                            "presentation must preserve the full error"
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn every_dialog_stays_inside_small_viewport() {
        for panel in [
            Panel::Welcome,
            Panel::Settings,
            Panel::Rules,
            Panel::Sessions,
            Panel::Files,
            Panel::Browser,
            Panel::Run,
            Panel::About,
        ] {
            let ctx = egui::Context::default();
            let mut app = app(&ctx);
            app.panel = panel;
            app.welcome_connect = true;
            for _ in 0..3 {
                let _ = ctx.run(input(760.0, 520.0), |ctx| app.windows(ctx));
            }
            let used = ctx.used_rect();
            assert!(
                used.min.x >= -1.0
                    && used.min.y >= -1.0
                    && used.max.x <= 761.0
                    && used.max.y <= 521.0,
                "dialog outside viewport: {used:?}"
            );
        }
    }
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    #[test]
    fn long_history_cannot_enlarge_sidebar_or_composer() {
        for width in [1000.0, 1280.0, 1920.0] {
            let ctx = egui::Context::default();
            let mut state = State::default();
            state.config.auto_updates = false;
            let mut app = CandyApp::create(&ctx, PathBuf::from("unused-test-data"), state, false);
            app.projects = vec!["test-project".into()];
            for i in 0..15 {
                app.state.chats.push(Dialog {
                    id: format!("chat-{i}"),
                    title: "Very long conversation title with spaces ".repeat(3),
                    messages: vec![],
                    project: if i < 2 {
                        Some("test-project".into())
                    } else {
                        None
                    },
                });
            }
            app.state.active = "chat-0".into();
            for _ in 0..3 {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 820.0),
                    )),
                    ..Default::default()
                };
                let _ = ctx.run(input, |ctx| {
                    app.sidebar(ctx);
                    let content = ctx.available_rect();
                    assert!(content.min.x <= 421.0, "sidebar overflow: {content:?}");
                    assert!(content.min.x >= 250.0);
                    app.composer(ctx);
                    let available = ctx.available_rect();
                    assert!(available.min.x <= 421.0);
                    assert!(available.max.x <= width + 1.0);
                    app.central(ctx);
                });
            }
        }
    }
}
