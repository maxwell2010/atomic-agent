use crate::{
    api, services, state,
    task::{self, TaskCheckpoint, TaskStatus},
    types::*,
    updater, workspace,
};
use eframe::egui::{self, Color32, RichText};
use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
use serde_json::{json, Value};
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
    const NO_TOOLS:&str="**Проверка действий Candy:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.";
    let (evidence, model) = text.split_once(DELIMITER)?;
    let (journal, note) = evidence
        .split_once("\n\n**Сообщение приложения:** ")
        .map(|(a, b)| (a, Some(b)))
        .unwrap_or((evidence, None));
    if evidence.starts_with(NO_TOOLS) {
        let suffix = evidence.strip_prefix(NO_TOOLS)?;
        if !suffix.is_empty() && !suffix.starts_with("\n\n**Сообщение приложения:** ")
        {
            return None;
        }
        let warning = evidence.contains("**Сообщение приложения:**");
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
        .strip_prefix("**Журнал инструментов Candy**\n\n")?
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
    let warning = errors > 0 || has_note;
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

enum Reply {
    Chat(String, Result<api::ChatOutcome, String>),
    Tool(Result<Value, String>),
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
    state: State,
    draft: String,
    search: String,
    notice: String,
    status: String,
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
    rx: Option<mpsc::Receiver<Reply>>,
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
    file_entries: Vec<Value>,
    file_note: String,
    browser_url: String,
    tool_output: String,
    browser_image: Option<egui::TextureHandle>,
    run_runtime: String,
    run_entry: String,
    run_task: String,
    logs: Vec<String>,
    confirm_delete: Option<String>,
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
        if let Ok(win) = std::env::var("WINDIR") {
            if let Ok(bytes) = std::fs::read(PathBuf::from(win).join("Fonts/segoeui.ttf")) {
                let mut fonts = egui::FontDefinitions::default();
                fonts
                    .font_data
                    .insert("system-ui".into(), egui::FontData::from_owned(bytes).into());
                fonts
                    .families
                    .entry(egui::FontFamily::Proportional)
                    .or_default()
                    .insert(0, "system-ui".into());
                ctx.set_fonts(fonts);
            }
        }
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
        let mut app = Self {
            data,
            state: initial,
            draft: String::new(),
            search: String::new(),
            notice: String::new(),
            status: initial_status,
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
            rx: None,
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
            file_entries: vec![],
            file_note: String::new(),
            browser_url: "https://example.com/".into(),
            tool_output: String::new(),
            browser_image: None,
            run_runtime: "python".into(),
            run_entry: "main.py".into(),
            run_task: "check".into(),
            logs: vec![],
            confirm_delete: None,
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
            if !app.settings.provider.trim().is_empty() {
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
    fn persist_checkpoint(&mut self, id: &str, checkpoint: TaskCheckpoint) -> bool {
        let Some(dialog) = self.state.chats.iter().find(|c| c.id == id) else {
            return false;
        };
        if !checkpoint.bound_to(&self.state.config, dialog) {
            self.cancel.store(true, Ordering::Relaxed);
            self.notice = "Контекст задачи изменился. Продолжение остановлено; выберите исходный проект или задайте новую цель".into();
            return false;
        }
        let mut next = self.state.clone();
        next.tasks.insert(id.to_owned(), checkpoint);
        match state::save(&self.data, &next) {
            Ok(()) => {
                self.state = next;
                true
            }
            Err(error) => {
                self.cancel.store(true, Ordering::Relaxed);
                self.notice = format!("Не удалось сохранить контрольную точку. Выполнение остановлено; проверьте доступ и свободное место перед продолжением. {error}");
                false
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
            let _ = update.ack.send(if saved {
                Ok(())
            } else {
                Err("Не удалось сохранить контрольную точку на диск".into())
            });
            if !saved {
                break;
            }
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
            TaskStatus::Review => "Требуется проверка",
            TaskStatus::Cancelled => "Остановлена пользователем",
        };
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!("Задача · {label}"))
                    .small()
                    .color(Color32::from_rgb(211, 173, 124)),
            );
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
        if !checkpoint.phase.is_empty() {
            ui.add(egui::Label::new(&checkpoint.phase).wrap());
        }
        if let Some(inflight) = &checkpoint.inflight {
            ui.add(egui::Label::new(RichText::new(format!("Операция требует свежей проверки: {} · {}. Автоматический повтор не разрешён",inflight.action,inflight.target)).color(Color32::from_rgb(239,185,112))).wrap());
        }
        egui::CollapsingHeader::new("Цель и подтверждения задачи").id_salt((&dialog.id,"task-checkpoint")).default_open(false).show(ui,|ui| {
            egui::ScrollArea::vertical().id_salt((&dialog.id,"task-checkpoint-details")).max_height(180.0).show(ui,|ui| {
                if bound { if let Some(goal)=dialog.messages.get(checkpoint.request_index) { ui.label("Исходный запрос пользователя:"); ui.add(egui::Label::new(&goal.content).wrap()); } }
                ui.add(egui::Label::new(checkpoint.safe_summary()).wrap());
                ui.label("Записи отражают прошлые результаты инструментов. Файлы и разрешения проверяются заново при продолжении.");
                for evidence in &checkpoint.evidence {
                    ui.add(egui::Label::new(format!("{} · {} · {} · {}",evidence.tool,evidence.action,evidence.target,evidence.state)).wrap());
                    if !evidence.detail.is_empty() { ui.add(egui::Label::new(&evidence.detail).wrap()); }
                    if let Some(hash)=&evidence.sha256 { ui.add(egui::Label::new(format!("SHA256: {hash}")).wrap()); }
                }
            });
        });
        ui.separator();
    }
    fn submit(&mut self) {
        if self.rx.is_some() {
            return;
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
        self.cancel = Arc::new(AtomicBool::new(false));
        let cancel = self.cancel.clone();
        self.rx = Some(rx);
        self.logs_rx = Some(log_rx);
        self.checkpoint_rx = Some((dialog.id.clone(), checkpoint_rx));
        self.logs.clear();
        self.notice.clear();
        thread::spawn(move || {
            let id = dialog.id.clone();
            let result = api::chat_task(cfg, prefs, dialog, prior, cancel, log_tx, checkpoint_tx);
            let _ = tx.send(Reply::Chat(id, result));
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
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
            self.rx = None;
            self.logs_rx = None;
            match reply {
                Reply::Chat(id, result) => {
                    // The worker has sent its last checkpoint before its terminal reply.
                    self.receive_checkpoints();
                    self.checkpoint_rx = None;
                    match result {
                        Ok(outcome) => {
                            if !self.persist_checkpoint(&id, outcome.task) { return; }
                            let mut next = self.state.clone();
                            if let Some(c) = next.chats.iter_mut().find(|c| c.id == id) {
                                if !outcome.text.trim().is_empty() {
                                c.messages.push(Message {
                                    role: "assistant".into(),
                                    content: outcome.text,
                                });
                                }
                            }
                            match state::save(&self.data, &next) { Ok(()) => self.state = next, Err(e) => self.notice = format!("Контрольная точка сохранена, но ответ сохранить не удалось: {e}") }
                        }
                        Err(e) => self.notice = format!("Задача остановлена: {e}. Исправьте указанную причину и нажмите «Продолжить»; права инструментов не изменяются"),
                    }
                    self.projects =
                        workspace::projects(&self.state.config.workspace).unwrap_or_default();
                }
                Reply::Tool(result) => match result {
                    Ok(value) => {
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
                        self.tool_output = serde_json::to_string_pretty(&value).unwrap_or_default();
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
    fn read_files(&mut self) {
        match workspace::tool(
            &self.state.config.workspace,
            &json!({"action":"list","path":self.file_path}),
        ) {
            Ok(v) => {
                self.file_entries = v["entries"].as_array().cloned().unwrap_or_default();
                self.file_content.clear();
                self.file_note.clear();
            }
            Err(e) => self.file_note = e,
        }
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
                ui.label(RichText::new("Ответ модели").small().weak());
                self.markdown_raw(ui, &format!("{id}-model"), view.model);
            }
        } else {
            self.markdown_raw(ui, id, text);
        }
    }
    fn markdown_raw(&mut self, ui: &mut egui::Ui, id: &str, text: &str) {
        ui.push_id(id, |ui| {
            let mut remaining = text;
            let mut part = 0;
            while let Some(start) = remaining.find("<details>") {
                CommonMarkViewer::new().show(ui, &mut self.cache, &remaining[..start]);
                let rest = &remaining[start + 9..];
                let Some(end) = rest.find("</details>") else {
                    CommonMarkViewer::new().show(ui, &mut self.cache, &remaining[start..]);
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
                        CommonMarkViewer::new().show(ui, &mut self.cache, content);
                    });
                remaining = &rest[end + 10..];
                part += 1;
            }
            for (index, chunk) in remaining.split("||").enumerate() {
                if index % 2 == 1 {
                    egui::CollapsingHeader::new("Скрытый текст")
                        .id_salt((id, "spoiler", index))
                        .show(ui, |ui| {
                            CommonMarkViewer::new().show(ui, &mut self.cache, chunk);
                        });
                } else {
                    CommonMarkViewer::new().show(ui, &mut self.cache, chunk);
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
    fn chat_row(&mut self, ui: &mut egui::Ui, c: &Dialog) {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - 44.0).max(40.0);
            let response = ui
                .add_sized(
                    [width, 40.0],
                    egui::Button::new(&c.title)
                        .corner_radius(12)
                        .selected(c.id == self.state.active)
                        .truncate(),
                )
                .on_hover_text(&c.title);
            if response.clicked() {
                self.state.active = c.id.clone();
                self.save();
            }
            if ui
                .add_enabled(self.rx.is_none(), egui::Button::new("×"))
                .on_hover_text("Переместить диалог в корзину")
                .clicked()
            {
                self.confirm_delete = Some(c.id.clone());
            }
        });
    }
    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("sidebar-v2")
            .resizable(true)
            .default_width(290.0)
            .width_range(250.0..=420.0)
            .frame(
                egui::Frame::new()
                    .fill(Color32::from_rgb(27, 30, 32))
                    .inner_margin(16.0),
            )
            .show(ctx, |outer| {
                // Child content must never enlarge the panel beyond its allocated width.
                let (rect, _) =
                    outer.allocate_exact_size(outer.available_size(), egui::Sense::hover());
                let mut child = outer.new_child(
                    egui::UiBuilder::new()
                        .max_rect(rect)
                        .layout(egui::Layout::top_down(egui::Align::Min)),
                );
                child.set_clip_rect(rect);
                let ui = &mut child;
                ui.heading("Candy");
                ui.label(RichText::new("от MintCandy").small().weak());
                ui.add_space(12.0);
                if ui
                    .add_enabled(
                        self.rx.is_none(),
                        egui::Button::new("+ Новый чат")
                            .min_size(egui::vec2(ui.available_width(), 40.0)),
                    )
                    .clicked()
                {
                    let p = self.project();
                    match state::new_dialog(&mut self.state, p) {
                        Ok(_) => self.save(),
                        Err(e) => self.notice = e,
                    }
                }
                ui.add(
                    egui::TextEdit::singleline(&mut self.search)
                        .min_size(egui::vec2(0.0, 40.0))
                        .margin(egui::Margin::symmetric(8, 8))
                        .hint_text("Поиск по чатам и проектам")
                        .desired_width(ui.available_width()),
                );
                ui.add_space(10.0);
                egui::ScrollArea::vertical()
                    .id_salt("project-chat-list-v2")
                    .auto_shrink([false, false])
                    .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                    .max_height((ui.available_height() - 182.0).max(40.0))
                    .show(ui, |ui| {
                        ui.label(RichText::new("Проекты").small().weak());
                        let term = self.search.to_lowercase();
                        for p in self.projects.clone() {
                            let linked: Vec<Dialog> = self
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
                            let header =
                                egui::CollapsingHeader::new(RichText::new(&p).color(if selected {
                                    Color32::from_rgb(138, 208, 183)
                                } else {
                                    Color32::from_rgb(228, 230, 232)
                                }))
                                .id_salt(("project", &p))
                                .show_background(true)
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
                        }
                        ui.add_space(8.0);
                        if ui.button("+ Создать проект").clicked() {
                            self.panel = Panel::Files;
                            self.new_project.clear();
                        }
                        ui.add_space(14.0);
                        ui.label(RichText::new("Недавние чаты").small().weak());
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
                ui.separator();
                let half = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
                ui.horizontal(|ui| {
                    if measured(
                        "sidebar-settings",
                        ui.add_sized([half, 40.0], egui::Button::new("Настройки")),
                    )
                    .clicked()
                    {
                        self.settings = self.state.config.clone();
                        self.panel = Panel::Settings;
                    }
                    if measured(
                        "sidebar-sessions",
                        ui.add_sized([half, 40.0], egui::Button::new("Сессии")),
                    )
                    .clicked()
                    {
                        self.panel = Panel::Sessions;
                    }
                });
                if measured(
                    "sidebar-about",
                    ui.add_sized([ui.available_width(), 40.0], egui::Button::new("О Candy")),
                )
                .clicked()
                {
                    self.panel = Panel::About;
                }
                ui.add(
                    egui::Label::new(
                        RichText::new(&self.state.config.workspace)
                            .size(10.0)
                            .weak(),
                    )
                    .truncate(),
                )
                .on_hover_text(&self.state.config.workspace);
                ui.label(
                    RichText::new(format!(
                        "v{} · Rust · собственное окно",
                        env!("CARGO_PKG_VERSION")
                    ))
                    .size(10.0)
                    .weak(),
                );
            });
    }
    fn composer(&mut self, ctx: &egui::Context) {
        let font = egui::TextStyle::Body.resolve(&ctx.style());
        let available_width = (ctx.available_rect().width() - 32.0).min(920.0);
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
            + if self.rx.is_none() { 0.0 } else { 50.0 };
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
            .show(ctx, |ui| {
                ui.set_max_width(ui.available_width().min(920.0));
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
                if self.rx.is_some() {
                    ui.horizontal(|ui| {
                        ui.set_min_height(40.0);
                        ui.spinner();
                        ui.add(
                            egui::Label::new(
                                self.logs
                                    .last()
                                    .map(String::as_str)
                                    .unwrap_or("Candy работает"),
                            )
                            .truncate(),
                        );
                    });
                }
                let shortcut = ui.input(|i| i.key_pressed(egui::Key::Enter) && !i.modifiers.shift);
                let mut focused = false;
                egui::Frame::new()
                    .fill(Color32::from_rgb(35, 37, 39))
                    .stroke(egui::Stroke::new(1.0_f32, Color32::from_gray(62)))
                    .corner_radius(16)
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
                                        .hint_text("Поручите задачу Candy")
                                        .desired_rows(2)
                                        .desired_width(ui.available_width()),
                                );
                                focused = r.has_focus();
                                measured("composer-input", r);
                            });
                        ui.horizontal(|ui| {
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
                                        if measured(
                                            "composer-send",
                                            ui.add_sized([40.0, 40.0], egui::Button::new("■")),
                                        )
                                        .on_hover_text("Остановить после шага")
                                        .clicked()
                                        {
                                            self.cancel.store(true, Ordering::Relaxed);
                                        }
                                    } else {
                                        let label = if Self::model_configured(&self.state.config) {
                                            "↑"
                                        } else {
                                            "↗"
                                        };
                                        if measured(
                                            "composer-send",
                                            ui.add_sized(
                                                [40.0, 40.0],
                                                egui::Button::new(RichText::new(label).size(14.0)),
                                            ),
                                        )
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
                    .inner_margin(24.0),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    let title = self
                        .active()
                        .map(|d| d.title.clone())
                        .unwrap_or_else(|| "Новый чат".into());
                    ui.add_sized(
                        [(ui.available_width() - 160.0).max(80.0), 40.0],
                        egui::Label::new(RichText::new(&title).strong()).truncate(),
                    )
                    .on_hover_text(title);
                    measured(
                        "header-tools",
                        ui.menu_button("Инструменты", |ui| {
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
                                .on_disabled_hover_text("Подключите локальный шлюз в настройках")
                                .clicked()
                            {
                                self.panel = Panel::Browser;
                                ui.close_menu();
                            }
                            if ui
                                .add_enabled(self.gateway_runner, egui::Button::new("Запуск кода"))
                                .on_disabled_hover_text("Подключите локальный шлюз в настройках")
                                .clicked()
                            {
                                self.panel = Panel::Run;
                                ui.close_menu();
                            }
                        })
                        .response,
                    );
                });
                ui.add(egui::Label::new(RichText::new(&self.status).small().weak()).truncate());
                ui.separator();
                let messages = self
                    .active()
                    .map(|d| d.messages.clone())
                    .unwrap_or_default();
                egui::ScrollArea::vertical()
                    .id_salt("conversation")
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width().min(900.0));
                        self.task_panel(ui);
                        if messages.is_empty() {
                            ui.add_space((ui.available_height() * 0.2).min(60.0));
                            ui.heading("С чем помочь?");
                            ui.label("Проекты, код и сайты - в собственном приложении Candy.");
                        }
                        for (index, m) in messages.iter().enumerate() {
                            ui.add_space(16.0);
                            if m.role == "user" {
                                egui::Frame::new()
                                    .fill(Color32::from_rgb(44, 44, 44))
                                    .corner_radius(14)
                                    .inner_margin(14.0)
                                    .show(ui, |ui| {
                                        ui.label(&m.content);
                                    });
                            } else {
                                self.markdown(ui, &format!("msg-{index}"), &m.content);
                                if ui.button("Копировать ответ").clicked() {
                                    ctx.copy_text(m.content.clone());
                                }
                            }
                            ui.add_space(10.0);
                        }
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
                egui::Window::new("Добро пожаловать в Candy").default_width(620.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{
                    ui.heading("Выберите, с чего начать");
                    ui.label("Candy - нативный клиент. Для ответов нужен готовый OpenAI-совместимый сервер модели. Модели, Docker и Chromium автоматически не устанавливаются.");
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
                egui::Window::new("Настройки Candy")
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
                        ui.label("Корзина диалогов");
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
                egui::Window::new("Файлы проекта").open(&mut open).default_width(760.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{if self.rx.is_some(){ui.disable();}ui.label(&self.state.config.workspace);ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.file_path).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).desired_width(ui.available_width().min(360.0)));if ui.button("Показать").clicked(){self.read_files();}});ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.new_project).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).hint_text("Название новой папки"));if ui.button("Создать папку проекта").clicked(){let name=self.new_project.trim().to_owned();if name.is_empty()||name.contains(['/', '\\']){self.file_note="Введите одно название папки".into();}else{match workspace::tool(&self.state.config.workspace,&json!({"action":"mkdir","path":name})){Ok(_)=>{self.projects=workspace::projects(&self.state.config.workspace).unwrap_or_default();self.select_project(&name);self.file_path=name;self.read_files();},Err(e)=>self.file_note=e}}}});egui::ScrollArea::vertical().id_salt("file-list").max_height(190.0).show(ui,|ui|{for e in self.file_entries.clone(){let name=e["name"].as_str().unwrap_or("");let kind=e["kind"].as_str().unwrap_or("");if ui.add_sized([ui.available_width(),40.0],egui::Button::new(format!("{}  {}",if kind=="directory"{"Папка"}else{"Файл"},name)).truncate()).clicked(){let p=if self.file_path=="."{name.into()}else{format!("{}/{}",self.file_path,name)};if kind=="directory"{self.file_path=p;self.read_files();}else{match workspace::tool(&self.state.config.workspace,&json!({"action":"read","path":p})){Ok(v)=>{self.file_path=p;self.file_content=v["content"].as_str().unwrap_or("").into();self.file_entries.clear();},Err(e)=>self.file_note=e}}}}});ui.add(egui::TextEdit::multiline(&mut self.file_content).font(egui::TextStyle::Monospace).desired_rows(12).desired_width(f32::INFINITY));ui.horizontal_wrapped(|ui|{if ui.button("Записать файл").clicked(){match workspace::tool(&self.state.config.workspace,&json!({"action":"write","path":self.file_path,"content":self.file_content})){Ok(_)=>self.file_note="Файл записан".into(),Err(e)=>self.file_note=e}}if ui.button("Переместить в корзину файлов").clicked(){match workspace::tool(&self.state.config.workspace,&json!({"action":"delete","path":self.file_path})){Ok(_)=>{self.file_note="Перемещено в корзину файлов".into();self.projects=workspace::projects(&self.state.config.workspace).unwrap_or_default();},Err(e)=>self.file_note=e}}});ui.label(&self.file_note);});
            }
            Panel::Browser => {
                egui::Window::new("Изолированный браузер сайта").open(&mut open).default_width(850.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{ui.label("Собственный Chromium без профиля и входов пользовательского браузера.");ui.label(&self.gateway_status);ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.browser_url).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).desired_width(ui.available_width().min(480.0)));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Открыть сайт")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.browser_ticket=None;self.browser_image=None;self.gateway("browser",json!({"action":"open","url":self.browser_url}));}});ui.horizontal_wrapped(|ui|{for(label,action)in[("Текст страницы","snapshot"),("HTML / DOM","html"),("Консоль","console"),("Сеть","network"),("Показатели","performance"),("Скриншот","screenshot")]{if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new(label)).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":action}));}}});ui.collapsing("Ручное действие на странице",|ui|{ui.label("Действия могут менять данные сайта. Проверьте код или селектор перед применением.");ui.horizontal_wrapped(|ui|{ui.add(egui::TextEdit::singleline(&mut self.browser_selector).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).hint_text("CSS-селектор кнопки").char_limit(500).desired_width(ui.available_width().min(360.0)));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Подготовить клик")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"propose_click","selector":self.browser_selector}));}});ui.add(egui::TextEdit::multiline(&mut self.browser_script).hint_text("JavaScript для текущей страницы").font(egui::TextStyle::Monospace).char_limit(8000).desired_rows(3).desired_width(f32::INFINITY));if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Подготовить JavaScript")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"propose_js","script":self.browser_script}));}if let Some(ticket)=self.browser_ticket.clone(){ui.separator();ui.label("Подготовленное действие:");ui.code(&self.browser_preview);ui.horizontal_wrapped(|ui|{if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Применить это действие")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"apply","ticket":ticket}));}if ui.add_enabled(self.rx.is_none()&&self.gateway_browser,egui::Button::new("Отклонить")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("browser",json!({"action":"discard","ticket":ticket}));}});}});egui::ScrollArea::vertical().id_salt("browser-output").max_height(480.0).show(ui,|ui|{if let Some(image)=&self.browser_image{ui.add(egui::Image::new(image).fit_to_exact_size(egui::vec2(ui.available_width().min(750.0),ui.available_width().min(750.0)*0.624)));}ui.add(egui::TextEdit::multiline(&mut self.tool_output).font(egui::TextStyle::Monospace).desired_rows(18).desired_width(f32::INFINITY));});});
            }
            Panel::Run => {
                egui::Window::new("Запуск и проверка проекта").open(&mut open).default_width(760.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).vscroll(true).max_height(window_height).show(ctx,|ui|{ui.label(format!("Проект: {}",self.project().unwrap_or_else(||"сначала выберите проект".into())));ui.label("Код исполняется в изолированной копии через локальный шлюз инструментов.");ui.label(&self.gateway_status);ui.horizontal_wrapped(|ui|{egui::ComboBox::from_id_salt("runtime").selected_text(&self.run_runtime).show_ui(ui,|ui|{for x in["python","node","typescript","go","rust"]{ui.selectable_value(&mut self.run_runtime,x.into(),x);}});egui::ComboBox::from_id_salt("run-task").selected_text(&self.run_task).show_ui(ui,|ui|{for x in["check","test","script"]{ui.selectable_value(&mut self.run_task,x.into(),x);}});ui.add(egui::TextEdit::singleline(&mut self.run_entry).min_size(egui::vec2(0.0,40.0)).margin(egui::Margin::symmetric(8,8)).desired_width(ui.available_width()));});if ui.add_enabled(self.rx.is_none()&&self.gateway_runner&&self.project().is_some(),egui::Button::new("Запустить проверку")).on_disabled_hover_text("Подключите локальный шлюз в настройках").clicked(){self.gateway("run",json!({"runtime":self.run_runtime,"task":self.run_task,"project":self.project(),"entry":self.run_entry,"args":[]}));}egui::ScrollArea::vertical().max_height(400.0).show(ui,|ui|{ui.add(egui::TextEdit::multiline(&mut self.tool_output).font(egui::TextStyle::Monospace).desired_rows(18).desired_width(f32::INFINITY));});});
            }
            Panel::About => {
                egui::Window::new("Candy от MintCandy").open(&mut open).default_width(500.0_f32.min(window_width)).max_width(window_width).constrain_to(viewport.shrink(16.0)).show(ctx,|ui|{ui.heading("Candy");ui.label(format!("Нативное приложение на Rust · v{}",env!("CARGO_PKG_VERSION")));ui.label("Интерфейс работает в своём окне, без HTML, WebView и профиля пользовательского браузера.");ui.label("Экосистема MintCandy");ui.horizontal_wrapped(|ui|{for domain in["https://mintcandy.pro","https://mintcandy.ru"]{if ui.button(domain).clicked(){self.browser_url=domain.into();self.panel=Panel::Browser;}}});ui.label("Модель, папка проектов и шлюз инструментов меняются в настройках. Чаты, правила и сессии сохраняются отдельно от файлов приложения.");});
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
                    ui.label("Диалог можно восстановить в разделе сессий.");
                    ui.horizontal_wrapped(|ui| {
                        if ui.button("В корзину").clicked() {
                            match state::delete_dialog(&mut self.state, &id) {
                                Ok(()) => self.save(),
                                Err(e) => self.notice = e,
                            }
                            self.confirm_delete = None;
                        }
                        if ui.button("Отмена").clicked() {
                            self.confirm_delete = None;
                        }
                    });
                });
        }
    }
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
    style.visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 65, 60);
    style.visuals.widgets.hovered.weak_bg_fill = Color32::from_rgb(48, 65, 60);
    style.visuals.widgets.hovered.bg_stroke =
        egui::Stroke::new(1.0_f32, Color32::from_rgb(85, 125, 108));
    style.visuals.widgets.active.bg_fill = Color32::from_rgb(56, 67, 65);
    style.visuals.widgets.active.weak_bg_fill = Color32::from_rgb(56, 67, 65);
    style.visuals.widgets.active.bg_stroke = egui::Stroke::new(1.0_f32, Color32::from_gray(115));
    style.visuals.widgets.open.bg_fill = Color32::from_rgb(42, 58, 52);
    style.visuals.widgets.open.weak_bg_fill = Color32::from_rgb(42, 58, 52);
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
        assert!(done
            .recv_timeout(std::time::Duration::from_secs(1))
            .unwrap()
            .is_err());
        assert!(app.cancel.load(Ordering::Relaxed));
        assert!(app.notice.contains("контрольную точку"));
        assert!(app.state.tasks.is_empty());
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
        let text="**Проверка действий Candy:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.\n\n**Сообщение приложения:** Проверьте SDK\\_fixture\\.md\n\n---\n\n**Ответ модели (может содержать неточности):**\n\nМодель не вернула текст";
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
    const DELIMITER: &str = "\n\n---\n\n**Ответ модели (может содержать неточности):**\n\n";
    fn ledger(errors: usize) -> String {
        format!("**Журнал инструментов Candy**\n\nПодтверждённые изменения файлов: 1. Завершённые запуски: 0. Чтение данных: 1. Ошибки/отказы: {}.\n\n{}",errors,"- Файлы: чтение: проверено\n".repeat(40))
    }
    fn app(ctx: &egui::Context) -> CandyApp {
        let mut s = State::default();
        s.config.auto_updates = false;
        s.config.setup_complete = true;
        CandyApp::create(ctx, PathBuf::from("unused-layout-data"), s, false)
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
            "Модель цитирует **Журнал инструментов Candy**{}это часть её текста",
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
        let no_tools=format!("**Проверка действий Candy:** в этом сообщении инструменты не вызывались. Изменения файлов, запуск кода и действия на сайтах не выполнялись.{}Обычный ответ",DELIMITER);
        let view = evidence_view(&no_tools).unwrap();
        assert_eq!(view.summary, "Без действий");
        assert!(!view.warning);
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
        for (width, height) in [(760.0, 520.0), (1000.0, 640.0), (1280.0, 820.0)] {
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
