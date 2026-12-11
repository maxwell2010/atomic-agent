//! User-owned local model settings. Model tools never call this module.
use crate::{gguf, gguf_runtime as runtime, gguf_setup, model_picker, local_runtime};
use eframe::egui;
use serde::{Deserialize, Serialize};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, sync::{atomic::{AtomicBool, Ordering}, mpsc, Arc}, thread};

const SETTINGS: &str = "gguf-model.json";
#[derive(Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Saved {
    file: Option<gguf::LocalFileProfile>,
    profile: Option<runtime::Profile>,
    lease: Option<runtime::Lease>,
    auto_start: bool,
}
impl Default for Saved {fn default()->Self {Self{file:None,profile:None,lease:None,auto_start:true}}}
pub enum Connection {
    Ready { provider: String, model: String },
    Stopped { provider: String, model: String },
}
enum Update {
    Message(String),
    Selected(Result<gguf::LocalFileProfile, String>),
    Started(Result<runtime::Started, runtime::StartError>),
    Status(Result<runtime::Status, String>),
    Stopped(Result<(), String>),
    RegisteredStopped(Result<String,String>),
}
pub struct GgufPanel {
    saved: Saved,
    path: String,
    memory_mib: u32,
    cpus: u8,
    context: u32,
    port: u16,
    large_confirmed: bool,
    message: String,
    rx: Option<mpsc::Receiver<Update>>,
    cancel: Arc<AtomicBool>,
    held: Option<runtime::Started>,
    load_failed: bool,
}
fn checked_path(data: &Path) -> Result<PathBuf, String> {
    for path in data.ancestors() {
        if let Ok(m) = fs::symlink_metadata(path) {
            if linked(&m) || !m.is_dir() { return Err("Папка настроек GGUF содержит ссылку или не является папкой".into()); }
        }
    }
    let path = data.join(SETTINGS);
    if let Ok(m) = fs::symlink_metadata(&path) {
        if linked(&m) || !m.is_file() || m.len() > 32768 { return Err("Некорректный файл настроек GGUF".into()); }
    }
    Ok(path)
}
fn linked(m: &fs::Metadata) -> bool {
    if m.file_type().is_symlink() { return true; }
    #[cfg(windows)] { use std::os::windows::fs::MetadataExt; if m.file_attributes() & 0x400 != 0 { return true; } }
    false
}
fn load(data: &Path) -> Result<Saved, String> {
    let path = checked_path(data)?;
    if !path.exists() { return Ok(Saved::default()); }
    let mut bytes = Vec::new();
    fs::File::open(path).map_err(|_| "Не удалось прочитать настройки GGUF")?.take(32769).read_to_end(&mut bytes).map_err(|_| "Не удалось прочитать настройки GGUF")?;
    if bytes.len() > 32768 { return Err("Настройки GGUF превышают 32 КиБ".into()); }
    let saved:Saved=serde_json::from_slice(&bytes).map_err(|_| "Настройки GGUF повреждены; исходный файл сохранён")?;
    match (&saved.profile,&saved.lease) {
        (Some(profile),Some(lease)) if runtime::plan(profile).is_ok()
            && serde_json::to_value(profile).ok()==serde_json::to_value(lease.profile()).ok()
            && saved.file.as_ref()==Some(&profile.file)=>(),
        (None,None)=>(),
        _=>return Err("Профиль GGUF и сохранённый запуск не совпадают; автоматическое восстановление отменено".into()),
    }
    Ok(saved)
}
fn persist(data: &Path, saved: &Saved) -> Result<(), String> {
    let target = checked_path(data)?;
    fs::create_dir_all(data).map_err(|_| "Не удалось создать папку настроек GGUF")?;
    let bytes = serde_json::to_vec_pretty(saved).map_err(|_| "Не удалось подготовить настройки GGUF")?;
    if bytes.len() > 32768 { return Err("Настройки GGUF превышают 32 КиБ".into()); }
    let temporary = data.join(format!(".gguf-{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let mut file = fs::OpenOptions::new().write(true).create_new(true).open(&temporary).map_err(|_| "Не удалось записать настройки GGUF")?;
        file.write_all(&bytes).and_then(|_| file.sync_all()).map_err(|_| "Не удалось сохранить настройки GGUF на диск")?;
        drop(file);
        checked_path(data)?;
        #[cfg(windows)] {
            use std::os::windows::ffi::OsStrExt;
            #[link(name="kernel32")] extern "system" { fn MoveFileExW(from:*const u16,to:*const u16,flags:u32)->i32; }
            let from: Vec<u16> = temporary.as_os_str().encode_wide().chain(Some(0)).collect();
            let to: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
            if unsafe { MoveFileExW(from.as_ptr(),to.as_ptr(),1|8) } == 0 { return Err("Не удалось заменить настройки GGUF; предыдущие сохранены".into()); }
        }
        #[cfg(not(windows))] fs::rename(&temporary,&target).map_err(|_| "Не удалось заменить настройки GGUF")?;
        Ok(())
    })();
    if result.is_err() { let _ = fs::remove_file(temporary); }
    result
}
impl GgufPanel {
    pub fn new(data: &Path) -> Self {
        let (saved, message,load_failed) = match load(data) { Ok(s) => (s,String::new(),false), Err(e) => (Saved::default(),e,true) };
        let path = saved.file.as_ref().map(|f| f.selection.path.clone()).unwrap_or_default();
        let memory_mib = saved.profile.as_ref().map(|p| p.memory_mib).unwrap_or(4096);
        let cpus = saved.profile.as_ref().map(|p| p.cpus).unwrap_or(4);
        let context = saved.profile.as_ref().map(|p| p.context).unwrap_or(4096);
        let port = saved.profile.as_ref().map(|p| p.port).unwrap_or(8097);
        Self {saved,path,memory_mib,cpus,context,port,large_confirmed:false,message,rx:None,cancel:Arc::new(AtomicBool::new(false)),held:None,load_failed}
    }
    pub fn busy(&self) -> bool { self.rx.is_some() }
    pub fn has_saved_lease(&self)->bool {self.saved.lease.is_some()}
    pub fn status_message(&self)->&str {&self.message}
    fn selection_matches_path(&self)->bool {self.saved.file.as_ref().is_some_and(|file|file.selection.path==self.path.trim())}
    pub fn matches_configuration(&self,provider:&str,model:&str)->bool {
        model==runtime::MODEL_ID&&self.saved.profile.as_ref().is_some_and(|p|runtime::plan(p).is_ok_and(|plan|plan.endpoint==provider))
    }
    fn begin(&mut self) -> mpsc::Sender<Update> {
        let (tx,rx)=mpsc::channel(); self.rx=Some(rx); self.cancel=Arc::new(AtomicBool::new(false)); tx
    }
    fn inspect(&mut self) {
        self.saved.file=None;
        let path = PathBuf::from(self.path.trim()); let tx=self.begin(); self.message="Читаю заголовок и структуру GGUF…".into();
        thread::spawn(move || { let _=tx.send(Update::Selected(gguf::LocalFileProfile::from_path(&path))); });
    }
    fn start(&mut self,data:&Path) {
        if !self.selection_matches_path(){self.message="Путь изменён. Сначала проверьте выбранный GGUF повторно.".into();return;}
        let Some(file)=self.saved.file.clone() else {self.message="Сначала выберите и проверьте GGUF".into();return;};
        if !file.selection.is_single_file(){self.message="Пока подключается только одиночный GGUF, без split/mmproj/LoRA.".into();return;}
        if !runtime::SUPPORTED_ARCHITECTURES.contains(&file.selection.architecture.as_str()){
            self.message=if file.selection.architecture=="qwen4exp" {"Этот qwen4exp используется подготовленной Strata. Обычный CPU-адаптер не может заменить её простой подстановкой файла; текущее подключение сохранено.".into()} else {format!("Архитектура {} пока не поддерживается этим локальным адаптером. Текущее подключение сохранено.",file.selection.architecture)};return;
        }
        let reserve=if self.context>4096 {1024u64*1024*1024}else{512u64*1024*1024};
        if file.selection.bytes.saturating_add(reserve)>u64::from(self.memory_mib)*1024*1024 {self.message="Указанного бюджета RAM недостаточно для файла и рабочего резерва модели.".into();return;}
        if file.selection.bytes>8*1073741824&&!self.large_confirmed {self.message="Сначала подтвердите запуск большой модели с выбранным бюджетом RAM.".into();return;}
        if self.saved.lease.is_some() {self.message="Сначала проверьте или остановите предыдущий GGUF-профиль".into();return;}
        let data=data.to_path_buf(); let mut saved=self.saved.clone();
        let (cpus,memory_mib,context,port,large)=(self.cpus,self.memory_mib,self.context,self.port,self.large_confirmed);
        let tx=self.begin(); let cancel=self.cancel.clone(); self.message="Подготавливаю локальный движок…".into();
        thread::spawn(move || {
            let result=(|| {
                let adapter=gguf_setup::ensure(&data,&cancel,|text|{let _=tx.send(Update::Message(text));}).map_err(|message|runtime::StartError{message,lease:None})?;
                let profile=runtime::Profile{version:1,confirmed:true,file,adapter,instance_id:uuid::Uuid::new_v4().simple().to_string(),port,cpus,memory_mib,context,large_model_confirmed:large,current_engine:None};
                let mut last_percent=101;
                let prepared=runtime::prepare(profile,&cancel,|done,total|{let percent=done.saturating_mul(100)/total.max(1);if percent!=last_percent {last_percent=percent;let _=tx.send(Update::Message(format!("Проверяю файл GGUF: {percent}%")));}}).map_err(|message|runtime::StartError{message,lease:None})?;
                let _=tx.send(Update::Message("Загружаю GGUF в локальный CPU-движок…".into()));
                runtime::start_with_journal(prepared,&cancel,|lease|{
                    saved.profile=Some(lease.profile().clone());saved.lease=Some(lease.clone());persist(&data,&saved)
                })
            })();
            let _=tx.send(Update::Started(result));
        });
    }
    pub fn poll(&mut self,data:&Path)->Option<Connection> {
        let mut updates=Vec::new();let mut disconnected=false;
        if let Some(rx)=&self.rx {loop {match rx.try_recv(){Ok(update)=>updates.push(update),Err(mpsc::TryRecvError::Empty)=>break,Err(mpsc::TryRecvError::Disconnected)=>{disconnected=true;break;}}}}
        let mut connection=None;
        for update in updates {
            match update {
                Update::Message(message)=>self.message=message,
                Update::Selected(result)=>{self.rx=None;match result {Ok(file)=>{self.path=file.selection.path.clone();self.saved.file=Some(file);self.message="Структура GGUF проверена. Совместимость и загрузка проверяются при подключении.".into();if let Err(e)=persist(data,&self.saved){self.message=e;}},Err(e)=>{self.saved.file=None;self.message=e}}},
                Update::Started(result)=>{self.rx=None;match result {
                    Ok(started)=>{self.saved.profile=Some(started.lease.profile().clone());self.saved.file=Some(started.lease.profile().file.clone());self.path=started.lease.profile().file.selection.path.clone();self.saved.lease=Some(started.lease.clone());connection=Some(Connection::Ready{provider:started.endpoint.clone(),model:runtime::MODEL_ID.into()});self.message=format!("Модель готова. {}",started.notice);self.held=Some(started);},
                    Err(error)=>{self.message=error.message;if let Some(lease)=error.lease {self.saved.profile=Some(lease.profile().clone());self.saved.lease=Some(lease);}}
                } if let Err(e)=persist(data,&self.saved){connection=None;self.message=e;}},
                Update::Status(result)=>{self.rx=None;match result {Ok(status)=>{let label=match status.state {runtime::RuntimeState::Missing=>"контейнер отсутствует",runtime::RuntimeState::Created=>"контейнер подготовлен",runtime::RuntimeState::Running=>"загружается",runtime::RuntimeState::Ready=>"готова",runtime::RuntimeState::Stopped=>"остановлена"};self.message=format!("Состояние локальной модели: {label}. {}",status.notice);},Err(e)=>self.message=e}},
                Update::Stopped(result)=>{self.rx=None;match result {Ok(())=>{let endpoint=self.saved.profile.as_ref().and_then(|p|runtime::plan(p).ok()).map(|p|p.endpoint);self.held=None;self.saved.lease=None;self.saved.profile=None;self.saved.auto_start=false;self.message="Локальный GGUF остановлен. Файл модели сохранён.".into();if let Err(e)=persist(data,&self.saved){self.message=e;}if let Some(provider)=endpoint {connection=Some(Connection::Stopped{provider,model:runtime::MODEL_ID.into()});}},Err(e)=>self.message=e}},
                Update::RegisteredStopped(result)=>{self.rx=None;self.message=result.unwrap_or_else(|e|e);},
            }
        }
        if disconnected&&self.rx.is_some(){self.rx=None;self.message="Операция GGUF прервалась. Проверьте сохранённое подключение перед повторным запуском.".into();if let Ok(saved)=load(data){self.saved=saved;}}
        connection
    }
    fn check(&mut self) {if let Some(lease)=self.saved.lease.clone(){let tx=self.begin();thread::spawn(move||{let _=tx.send(Update::Status(runtime::status(&lease)));});}}
    fn resume(&mut self){if let Some(lease)=self.saved.lease.clone(){let tx=self.begin();let cancel=self.cancel.clone();thread::spawn(move||{let _=tx.send(Update::Started(runtime::resume_existing(lease,&cancel)));});}}
    /// Restart adopts only a live owned service. Never replays an uncertain create.
    pub fn auto_check(&mut self,provider:&str,model:&str) {
        if !self.busy()&&self.saved.auto_start&&self.matches_configuration(provider,model){self.resume();}
    }
    pub fn show(&mut self,ui:&mut egui::Ui,data:&Path,other_busy:bool,registered:Option<(&str,&str)>) {
        ui.collapsing("Локальная модель из GGUF",|ui| {
            if self.load_failed {ui.label(&self.message);ui.label("Повреждённые настройки не перезаписываются. Сохраните их копию и исправьте файл gguf-model.json перед повторным открытием.");return;}
            ui.label("Выберите файл .gguf на своём компьютере. Модель не копируется и не загружается в интернет.");
            let busy=other_busy||self.busy();
            let file_busy=busy||self.saved.lease.is_some();
            if ui.add_enabled(!file_busy,egui::TextEdit::singleline(&mut self.path).desired_width(f32::INFINITY).hint_text("Путь к GGUF")).changed(){self.saved.file=None;}
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(!file_busy,egui::Button::new("Выбрать GGUF…")).clicked(){match model_picker::pick_gguf(){Ok(Some(path))=>{self.path=path.to_string_lossy().into();self.inspect();},Ok(None)=>(),Err(e)=>self.message=e}}
                if ui.add_enabled(!file_busy,egui::Button::new("Проверить файл")).clicked(){self.inspect();}
            });
            if let Some(file)=&self.saved.file {ui.label(format!("{} · {} · {:.2} ГиБ · {} тензоров",file.selection.name.as_deref().unwrap_or("GGUF"),file.selection.architecture,file.selection.bytes as f64/1073741824.0,file.selection.tensor_count));}
            ui.label("Первый адаптер использует CPU в Docker. Подготовленные модели Strata подключаются отдельно. Смена файла сама по себе не подтверждает совместимость движка.");
            ui.add_enabled_ui(!file_busy,|ui|{ui.horizontal_wrapped(|ui|{
                ui.label("RAM, МиБ");ui.add(egui::DragValue::new(&mut self.memory_mib).range(1024..=65536));
                ui.label("CPU");ui.add(egui::DragValue::new(&mut self.cpus).range(1..=16));
                ui.label("Контекст");ui.add(egui::DragValue::new(&mut self.context).range(512..=8192));
                ui.label("Порт");ui.add(egui::DragValue::new(&mut self.port).range(1024..=65535));
            });if self.saved.file.as_ref().is_some_and(|f|f.selection.bytes>8*1073741824){ui.checkbox(&mut self.large_confirmed,"Подтверждаю запуск большой модели с указанным бюджетом памяти");}});
            ui.horizontal_wrapped(|ui|{
                if let Some((provider,model))=registered {
                    if ui.add_enabled(!busy,egui::Button::new("Остановить текущую локальную модель")).clicked(){
                        let data=data.to_path_buf();let provider=provider.to_string();let model=model.to_string();let tx=self.begin();
                        thread::spawn(move||{let _=tx.send(Update::RegisteredStopped(local_runtime::stop_engine(&data,&provider,&model)));});
                    }
                }
                if ui.add_enabled(!busy&&self.selection_matches_path()&&self.saved.lease.is_none(),egui::Button::new("Подключить GGUF")).clicked(){self.start(data);}
                if ui.add_enabled(!busy&&self.saved.lease.is_some(),egui::Button::new("Проверить подключение")).clicked(){self.check();}
                if ui.add_enabled(!busy&&self.saved.lease.is_some(),egui::Button::new("Возобновить GGUF")).clicked(){self.resume();}
                if ui.add_enabled(!busy&&self.saved.lease.is_some(),egui::Button::new("Остановить GGUF")).clicked(){if let Some(lease)=self.saved.lease.clone(){let tx=self.begin();thread::spawn(move||{let _=tx.send(Update::Stopped(runtime::teardown(&lease)));});}}
                if self.busy()&&ui.button("Отменить").clicked(){self.cancel.store(true,Ordering::Relaxed);self.message="Запрошена отмена; ожидаю подтверждение операции".into();}
            });
            ui.add_enabled_ui(!busy,|ui|{if ui.checkbox(&mut self.saved.auto_start,"Восстанавливать подключение к этому GGUF при открытии").changed(){if let Err(e)=persist(data,&self.saved){self.message=e;}}});
            if !self.message.is_empty(){ui.label(&self.message);}
        });
    }
}
impl Drop for GgufPanel {fn drop(&mut self){self.cancel.store(true,Ordering::Relaxed);}}

#[cfg(test)]
mod tests {
    use super::*;
    struct Fixture(PathBuf);
    impl Fixture {fn new()->Self{let p=std::env::temp_dir().join(format!("atomic-gguf-settings-{}",uuid::Uuid::new_v4()));fs::create_dir(&p).unwrap();Self(p)}}
    impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    #[test]fn atomic_settings_roundtrip_preserves_unrelated_application_data(){
        let f=Fixture::new();fs::write(f.0.join("state.json"),b"USER_HISTORY_MARKER").unwrap();
        persist(&f.0,&Saved::default()).unwrap();assert!(load(&f.0).unwrap().auto_start);
        let saved=Saved{auto_start:false,..Saved::default()};persist(&f.0,&saved).unwrap();assert!(!load(&f.0).unwrap().auto_start);
        assert_eq!(fs::read(f.0.join("state.json")).unwrap(),b"USER_HISTORY_MARKER");
        assert_eq!(fs::read_dir(&f.0).unwrap().count(),2);
    }
    #[test]fn corrupt_profile_is_reported_without_replacing_it(){
        let f=Fixture::new();fs::write(f.0.join(SETTINGS),b"{broken-lease").unwrap();
        let panel=GgufPanel::new(&f.0);assert!(panel.load_failed);assert!(!panel.busy());
        assert_eq!(fs::read(f.0.join(SETTINGS)).unwrap(),b"{broken-lease");
    }
    #[test]fn disconnected_worker_cannot_leave_permanent_spinner_or_start_model(){
        let f=Fixture::new();let mut panel=GgufPanel::new(&f.0);let tx=panel.begin();drop(tx);
        assert!(panel.poll(&f.0).is_none());assert!(!panel.busy());assert!(panel.message.contains("прервалась"));
        assert!(!f.0.join(SETTINGS).exists());
    }
    #[test]fn edited_path_cannot_activate_a_previously_validated_different_file(){
        let f=Fixture::new();let mut panel=GgufPanel::new(&f.0);
        let path=f.0.join("first.gguf").to_string_lossy().to_string();
        panel.saved.file=Some(gguf::LocalFileProfile{version:1,selection:gguf::Selection{path:path.clone(),bytes:1024,modified_unix_ms:None,version:3,tensor_count:1,architecture:"qwen3".into(),name:None,split:None}});
        panel.path=path;assert!(panel.selection_matches_path());
        panel.path=f.0.join("second.gguf").to_string_lossy().to_string();
        panel.start(&f.0);assert!(!panel.busy());assert!(panel.message.contains("Путь изменён"));
        assert!(!f.0.join(SETTINGS).exists());
    }
    #[test]fn checking_ready_status_does_not_switch_connection(){
        let f=Fixture::new();let mut panel=GgufPanel::new(&f.0);let tx=panel.begin();
        tx.send(Update::Status(Ok(runtime::Status{state:runtime::RuntimeState::Ready,endpoint:"http://127.0.0.1:8097/v1".into(),notice:String::new()}))).unwrap();
        assert!(panel.poll(&f.0).is_none());assert!(!panel.busy());assert!(panel.message.contains("готова"));
        assert!(!f.0.join(SETTINGS).exists());
    }
}
