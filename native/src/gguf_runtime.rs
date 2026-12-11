//! Explicit user-selected GGUF activation in a separate, restricted CPU-only Docker service.
//! No image pull/build, host inference, project mounts, provider secrets or changes to Strata.
//! AdapterApproval must come from the application's trusted setup/build receipt, not GGUF metadata.
use crate::gguf::LocalFileProfile;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{fs::{self, File, OpenOptions}, io::Read, path::Path, process::{Command, Stdio}, sync::atomic::{AtomicBool, Ordering}, thread, time::{Duration, Instant, SystemTime}};

pub const RUNTIME_ARCHIVE_SHA256: &str = "59087e9af2e630a53bc41949c297b69a34d8c2b5aa6b60e1aa1fe11804d0a76b";
const RECIPE: &str = include_str!("../../src/managed-model/Dockerfile");
const OWNER: &str = "atomic-agent-gguf-cpu-v1";
const OWNER_LABEL: &str = "com.mintcandy.atomic-agent.gguf";
const MIB: u64 = 1024 * 1024;
const MAX_COMMAND_OUTPUT: usize = 262144;
pub const MODEL_ID: &str = "local-gguf-model";
/// Narrow initial allowlist, checked against b12977 src/models/{llama,qwen2,qwen3}.cpp.
/// Presence here still does not certify every tensor quantization or memory layout.
pub const SUPPORTED_ARCHITECTURES: &[&str] = &["llama", "qwen2", "qwen3"];
pub fn recipe_sha256() -> String { format!("{:x}", Sha256::digest(RECIPE.replace("\r\n", "\n").as_bytes())) }
fn hex(s: &str) -> bool { s.len()==64 && s.bytes().all(|c|c.is_ascii_digit() || (b'a'..=b'f').contains(&c)) }
fn image_id(s: &str) -> bool { s.strip_prefix("sha256:").is_some_and(hex) }
fn local_endpoint() -> &'static str { if cfg!(windows) { "npipe:////./pipe/dockerDesktopLinuxEngine" } else { "unix:///var/run/docker.sock" } }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdapterApproval {
    pub image_id: String,
    pub recipe_sha256: String,
    pub runtime_archive_sha256: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EngineBinding { pub container_id: String, pub image_id: String }
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub version: u32,
    pub confirmed: bool,
    pub file: LocalFileProfile,
    pub adapter: AdapterApproval,
    /// A random application-generated UUID in simple lowercase hexadecimal form.
    pub instance_id: String,
    pub port: u16,
    pub cpus: u8,
    pub memory_mib: u32,
    pub context: u32,
    #[serde(default)] pub large_model_confirmed: bool,
    /// Bound current engine from the existing trusted runtime profile, if any.
    #[serde(default)] pub current_engine: Option<EngineBinding>,
}
#[derive(Clone, Debug)]
pub struct Plan {
    pub container: String, pub network: String, pub endpoint: String,
    pub model_bytes: u64, pub memory_bytes: u64, pub minimum_memory_bytes: u64,
    pub notice: String,
}
impl Profile {
    fn validate(&self) -> Result<(), String> {
        if self.version!=1 || !self.confirmed { return Err("Запуск GGUF требует явного подтверждения пользователя".into()); }
        if !image_id(&self.adapter.image_id) || self.adapter.recipe_sha256!=recipe_sha256() || self.adapter.runtime_archive_sha256!=RUNTIME_ARCHIVE_SHA256 {
            return Err("Нужен проверенный локальный CPU-адаптер из закреплённого рецепта установки".into());
        }
        if self.instance_id.len()!=32 || !self.instance_id.bytes().all(|c|c.is_ascii_digit()||(b'a'..=b'f').contains(&c)) {return Err("Некорректный идентификатор профиля GGUF".into());}
        if !(1024..=65535).contains(&self.port) || !(1..=16).contains(&self.cpus) || !(1024..=65536).contains(&self.memory_mib) || !(512..=8192).contains(&self.context) {
            return Err("Лимиты CPU/RAM/контекста или loopback-порт вне допустимых границ".into());
        }
        if self.current_engine.as_ref().is_some_and(|e|!hex(&e.container_id)||!image_id(&e.image_id)) {return Err("Некорректная привязка текущей модели".into());}
        if !self.file.selection.is_single_file() {return Err("Этот CPU-адаптер принимает только одиночный GGUF, без split/mmproj/LoRA".into());}
        if !SUPPORTED_ARCHITECTURES.contains(&self.file.selection.architecture.as_str()) {
            return Err(if self.file.selection.architecture=="qwen4exp" {"qwen4exp не подтверждён для обычного llama.cpp CPU; используйте отдельно подготовленный совместимый Strata, без автоматического переключения."} else {"Архитектура GGUF не входит в проверенный список этого CPU-адаптера b12977. Успешный разбор заголовка не означает поддержку загрузки."}.into());
        }
        if self.file.selection.bytes>8*1024*MIB && !self.large_model_confirmed {return Err("Большая модель не запускается автоматически: подтвердите её размер и CPU/RAM-бюджет отдельно".into());}
        let source=mount_source(&self.file.selection.path)?;
        if source.is_empty() {return Err("Не выбран GGUF".into());}
        let reserve=if self.context>4096 {1024*MIB} else {512*MIB};
        let needed=self.file.selection.bytes.checked_add(reserve).ok_or("Размер модели превышает бюджет")?;
        if needed>u64::from(self.memory_mib)*MIB {return Err("Недостаточный CPU/RAM-бюджет: нужны размер GGUF и как минимум 512-1024 МиБ резерва; KV/архитектура могут потребовать больше".into());}
        Ok(())
    }
}
fn mount_source(path:&str)->Result<String,String> {
    // Docker --mount uses comma-delimited fields. Refuse ambiguous paths rather than quoting shell text.
    if path.chars().any(|c|c.is_control()||matches!(c,','|'"')) {return Err("Путь GGUF содержит неподдерживаемые для single-file mount символы".into());}
    #[cfg(windows)]
    let path=path.strip_prefix(r"\\?\").unwrap_or(path);
    if !Path::new(path).is_absolute() {return Err("Нужен абсолютный локальный путь GGUF".into());}
    Ok(path.to_owned())
}
pub fn plan(profile:&Profile)->Result<Plan,String> {
    profile.validate()?;
    let reserve=if profile.context>4096 {1024*MIB} else {512*MIB};
    Ok(Plan {container:format!("atomic-gguf-{}",profile.instance_id),network:format!("atomic-gguf-net-{}",profile.instance_id),endpoint:format!("http://127.0.0.1:{}/v1",profile.port),model_bytes:profile.file.selection.bytes,memory_bytes:u64::from(profile.memory_mib)*MIB,minimum_memory_bytes:profile.file.selection.bytes+reserve,notice:"Обычный llama.cpp CPU-only. GTX 1070 и другие GPU этим адаптером не используются. Размер/KV/архитектура GGUF могут не поддерживаться; это не ускоренная замена Strata и не гарантия вместимости.".into()})
}
#[derive(Clone, Debug, PartialEq)]
struct Identity { bytes:u64, modified:Option<SystemTime>, device:u64, index:u64, changed:i128 }
fn identity(file:&File)->Result<Identity,String> {
    let m=file.metadata().map_err(|_|"Нет метаданных выбранного GGUF")?;
    if !m.is_file() || m.file_type().is_symlink() {return Err("Нужен обычный файл GGUF".into());}
    #[cfg(unix)] {
        use std::os::unix::fs::MetadataExt;
        if m.nlink()!=1 {return Err("Hardlink GGUF не поддерживается".into());}
        return Ok(Identity{bytes:m.len(),modified:m.modified().ok(),device:m.dev(),index:m.ino(),changed:i128::from(m.ctime())*1_000_000_000+i128::from(m.ctime_nsec())});
    }
    #[cfg(windows)] {
        use std::os::windows::io::AsRawHandle;
        #[repr(C)] struct Info {attrs:u32,create:[u32;2],access:[u32;2],write:[u32;2],volume:u32,high:u32,low:u32,links:u32,index_high:u32,index_low:u32}
        #[link(name="kernel32")] extern "system" {fn GetFileInformationByHandle(h:*mut std::ffi::c_void,info:*mut Info)->i32;}
        let mut info:Info=unsafe{std::mem::zeroed()};
        if unsafe{GetFileInformationByHandle(file.as_raw_handle(),&mut info)}==0 || info.attrs&0x400!=0 || info.links!=1 {return Err("GGUF identity/reparse/hardlink проверка не пройдена".into());}
        return Ok(Identity{bytes:m.len(),modified:m.modified().ok(),device:u64::from(info.volume),index:(u64::from(info.index_high)<<32)|u64::from(info.index_low),changed:0});
    }
    #[cfg(not(any(unix,windows)))] {let _=m;Err("Платформа не поддерживает безопасную проверку GGUF identity".into())}
}
fn hold(path:&Path)->Result<File,String> {
    let mut o=OpenOptions::new();o.read(true);
    #[cfg(windows)] {use std::os::windows::fs::OpenOptionsExt;o.custom_flags(0x0020_0000).share_mode(1);}
    #[cfg(target_os="linux")] {use std::os::unix::fs::OpenOptionsExt;o.custom_flags(0x0002_0000);}
    o.open(path).map_err(|_|"GGUF не удалось удержать только для чтения".into())
}
pub struct Prepared {profile:Profile, plan:Plan, file:File, identity:Identity, sha256:String}
impl Prepared {
    pub fn profile(&self)->&Profile {&self.profile}
    pub fn plan(&self)->&Plan {&self.plan}
    pub fn sha256(&self)->&str {&self.sha256}
    fn revalidate(&self)->Result<(),String> {
        self.profile.file.reinspect()?;
        if identity(&self.file)?!=self.identity || identity(&hold(Path::new(&self.profile.file.selection.path))?)?!=self.identity {return Err("GGUF заменён или изменён; требуется повторная явная подготовка".into());}
        Ok(())
    }
}
/// Explicit activation worker, never a settings-frame operation. Hash once, cancellably.
pub fn prepare(profile:Profile,cancel:&AtomicBool,mut progress:impl FnMut(u64,u64))->Result<Prepared,String> {
    let plan=plan(&profile)?;
    profile.file.reinspect()?;
    let mut file=hold(Path::new(&profile.file.selection.path))?;let before=identity(&file)?;
    if before.bytes!=profile.file.selection.bytes {return Err("Размер GGUF изменился".into());}
    let mut hash=Sha256::new();let mut buffer=vec![0u8;1024*1024];let mut bytes=0u64;
    loop {if cancel.load(Ordering::Relaxed){return Err("Подготовка GGUF отменена".into());}
        let n=file.read(&mut buffer).map_err(|_|"Ошибка чтения выбранного GGUF")?;if n==0{break;}bytes+=n as u64;
        if bytes>before.bytes {return Err("GGUF изменился во время подготовки".into());}hash.update(&buffer[..n]);progress(bytes,before.bytes);
    }
    if bytes!=before.bytes || identity(&file)?!=before {return Err("GGUF изменился во время подготовки".into());}
    let prepared=Prepared{profile,plan,file,identity:before,sha256:format!("{:x}",hash.finalize())};prepared.revalidate()?;Ok(prepared)
}
trait Docker {fn call(&self,args:&[String])->Result<String,String>;}
struct LocalDocker;
impl Docker for LocalDocker {
    fn call(&self,args:&[String])->Result<String,String> {
        let mut c=Command::new("docker");c.args(["--host",local_endpoint()]).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(windows)] {use std::os::windows::process::CommandExt;c.creation_flags(0x08000000);}
        for key in ["DOCKER_HOST","DOCKER_CONTEXT","DOCKER_TLS_VERIFY","DOCKER_CERT_PATH"] { c.env_remove(key); }
        let mut child=c.spawn().map_err(|_|"Локальный Docker CLI недоступен; установите/запустите Docker Desktop явно")?;
        let out=child.stdout.take().ok_or("Нет stdout Docker")?;let err=child.stderr.take().ok_or("Нет stderr Docker")?;
        let (out_tx,out_rx)=std::sync::mpsc::channel();let (err_tx,err_rx)=std::sync::mpsc::channel();
        thread::spawn(move||{let mut b=Vec::new();let result=out.take((MAX_COMMAND_OUTPUT+1) as u64).read_to_end(&mut b).map(|_|b);let _=out_tx.send(result);});
        thread::spawn(move||{let mut b=Vec::new();let result=err.take(8193).read_to_end(&mut b).map(|_|b);let _=err_tx.send(result);});
        let begin=Instant::now();let status=loop {if let Some(s)=child.try_wait().map_err(|_|"Ошибка ожидания Docker")?{break s;}
            if begin.elapsed()>Duration::from_secs(20){let _=child.kill();let _=child.wait();return Err("Таймаут Docker; состояние собственной операции нужно проверить по lease".into());}thread::sleep(Duration::from_millis(25));};
        let out=out_rx.recv_timeout(Duration::from_secs(2)).map_err(|_|"Таймаут stdout Docker")?.map_err(|_|"Ошибка stdout Docker")?;
        let err=err_rx.recv_timeout(Duration::from_secs(2)).map_err(|_|"Таймаут stderr Docker")?.map_err(|_|"Ошибка stderr Docker")?;
        if out.len()>MAX_COMMAND_OUTPUT || err.len()>8192 {return Err("Вывод Docker превысил лимит".into());}
        if !status.success(){return Err(format!("Docker отклонил {}. Образ не скачивался; проверьте локальный adapter/порт/ресурсы.",args.first().map(String::as_str).unwrap_or("operation")));}
        String::from_utf8(out).map_err(|_|"Некорректный вывод Docker".into())
    }
}
fn args(parts:&[&str])->Vec<String>{parts.iter().map(|s|s.to_string()).collect()}
fn inspect(d:&impl Docker,kind:&str,id:&str)->Result<Value,String>{
    let raw=d.call(&args(&[kind,"inspect",id]))?;let v:Value=serde_json::from_str(&raw).map_err(|_|"Некорректный Docker inspect")?;
    let values=v.as_array().filter(|v|v.len()==1).ok_or("Нужен единственный объект Docker inspect")?;Ok(values[0].clone())
}
fn empty_array_or_null(value:&Value)->bool {value.is_null() || value.as_array().is_some_and(|a|a.is_empty())}
fn image_ok(value:&Value,approval:&AdapterApproval)->bool {
    value["Id"]==approval.image_id && value["Os"]=="linux" && value["Architecture"]=="amd64"
        && value["Config"]["User"]=="65534:65534"
        && value["Config"]["Entrypoint"]==json!(["/opt/llama/llama-server"])
        && (value["Config"]["Volumes"].is_null() || value["Config"]["Volumes"].as_object().is_some_and(|v|v.is_empty()))
}
/// Read-only; an absent/unapproved image is an error, never a pull/build request.
pub fn available(approval:&AdapterApproval)->Result<(),String>{
    if !image_id(&approval.image_id)||approval.recipe_sha256!=recipe_sha256()||approval.runtime_archive_sha256!=RUNTIME_ARCHIVE_SHA256 {return Err("Не подтверждено происхождение CPU-адаптера".into());}
    if !image_ok(&inspect(&LocalDocker,"image",&approval.image_id)?,approval){return Err("Локальный образ не соответствует подтверждённому CPU-адаптеру".into());}Ok(())
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lease {profile:Profile, nonce:String, profile_hash:String, model_sha256:String}
impl Lease {
    pub fn container(&self)->String{format!("atomic-gguf-{}",self.profile.instance_id)}
    pub fn network(&self)->String{format!("atomic-gguf-net-{}",self.profile.instance_id)}
    pub fn matches_profile(&self,profile:&Profile)->bool { self.validate().is_ok() && profile_hash(profile).is_ok_and(|hash|hash==self.profile_hash) }
    pub fn profile(&self)->&Profile {&self.profile}
    pub fn model_sha256(&self)->&str {&self.model_sha256}
    fn labels(&self)->Vec<(String,String)>{vec![(OWNER_LABEL.into(),OWNER.into()),("com.mintcandy.gguf.lease".into(),self.nonce.clone()),("com.mintcandy.gguf.profile".into(),self.profile_hash.clone()),("com.mintcandy.gguf.sha256".into(),self.model_sha256.clone())]}
    fn validate(&self)->Result<(),String>{self.profile.validate()?;if !hex(&self.nonce)||!hex(&self.profile_hash)||!hex(&self.model_sha256)||self.profile_hash!=profile_hash(&self.profile)?{return Err("Некорректный lease GGUF".into());}Ok(())}
}
fn profile_hash(p:&Profile)->Result<String,String>{Ok(format!("{:x}",Sha256::digest(serde_json::to_vec(p).map_err(|_|"Некорректный профиль")?)))}
fn owned_labels(value:&Value,lease:&Lease,container:bool)->bool {
    let labels=if container {&value["Config"]["Labels"]}else{&value["Labels"]};lease.labels().iter().all(|(k,v)|labels.get(k).and_then(Value::as_str)==Some(v))
}
fn owned_container(v:&Value,l:&Lease)->bool{
    if !owned_labels(v,l,true)||v["Image"]!=l.profile.adapter.image_id||v["Name"].as_str()!=Some(format!("/{}",l.container()).as_str()){return false;}
    let Some(mounts)=v["Mounts"].as_array() else{return false;};
    mounts.len()==1 && mounts[0]["Type"]=="bind" && mounts[0]["Destination"]=="/models/model.gguf" && mounts[0]["RW"]==false
        && mounts[0]["Source"].as_str().is_some_and(|s|normalized_path(s).is_some_and(|actual|normalized_path(&l.profile.file.selection.path).is_some_and(|expected|actual==expected)))
        && v["HostConfig"]["ReadonlyRootfs"]==true && v["Config"]["User"]=="65534:65534"
        && v["Config"]["Entrypoint"]==json!(["/opt/llama/llama-server"])
        && v["HostConfig"]["Privileged"]==false && v["HostConfig"]["CapDrop"]==json!(["ALL"])
        && empty_array_or_null(&v["HostConfig"]["CapAdd"])
        && empty_array_or_null(&v["HostConfig"]["Devices"])
        && empty_array_or_null(&v["HostConfig"]["DeviceRequests"])
        && v["HostConfig"]["SecurityOpt"]==json!(["no-new-privileges:true"])
        && v["HostConfig"]["Memory"]==u64::from(l.profile.memory_mib)*MIB
        && v["HostConfig"]["MemorySwap"]==u64::from(l.profile.memory_mib)*MIB
        && v["HostConfig"]["PidsLimit"]==128
        && v["HostConfig"]["NanoCpus"]==u64::from(l.profile.cpus)*1_000_000_000
        && v["HostConfig"]["NetworkMode"]==l.network()
        && v["HostConfig"]["PortBindings"]==json!({"8080/tcp":[{"HostIp":"127.0.0.1","HostPort":l.profile.port.to_string()}]})
}
fn windows_mount_path(s:&str)->Option<String>{
    let source=s.strip_prefix(r"\\?\").unwrap_or(s).replace('\\',"/");
    let (drive,rest)=if let Some(tail)=source.strip_prefix("/run/desktop/mnt/host/"){
        let (drive,rest)=tail.split_once('/')?;
        if drive.len()!=1||!drive.as_bytes()[0].is_ascii_alphabetic(){return None;}(drive.as_bytes()[0],rest)
    }else{
        let bytes=source.as_bytes();if bytes.len()<4||!bytes[0].is_ascii_alphabetic()||bytes[1]!=b':'||bytes[2]!=b'/'{return None;}(bytes[0],&source[3..])
    };
    if rest.split('/').any(|p|p.is_empty()||p=="."||p==".."||p.ends_with('.')||p.ends_with(' ')||p.chars().any(|c|c.is_control()||matches!(c,':'|'"'|'<'|'>'|'|'|'?'|'*'))){return None;}
    Some(format!("{}:/{}",(drive as char).to_ascii_lowercase(),rest.to_lowercase()))
}
fn normalized_path(s:&str)->Option<String>{
    if cfg!(windows){windows_mount_path(s)}else{Some(s.to_owned())}
}
fn model_container(v:&Value,p:&Profile)->bool {
    if v["State"]["Running"]!=true{return false;}
    if v["Image"]==p.adapter.image_id || v["Config"]["Labels"][OWNER_LABEL]==OWNER{return true;}
    if p.current_engine.as_ref().is_some_and(|e|v["Id"]==e.container_id&&v["Image"]==e.image_id){return true;}
    ["Entrypoint","Cmd"].iter().any(|field|v["Config"][*field].as_array().is_some_and(|parts|parts.iter().filter_map(Value::as_str).any(|s|matches!(s.rsplit(['/', '\\']).next().unwrap_or(s),"llama-server"|"llama-server.exe"|"strata"|"strata.exe"))))
}
fn preflight(d:&impl Docker,p:&Profile)->Result<(),String>{
    if !image_ok(&inspect(d,"image",&p.adapter.image_id)?,&p.adapter){return Err("Подтверждённый локальный CPU-образ недоступен; pull не выполняется".into());}
    let memory=d.call(&args(&["info","--format","{{json .MemTotal}}"] ))?.trim().parse::<u64>().map_err(|_|"Нет бюджета памяти Docker")?;
    if u64::from(p.memory_mib)*MIB>memory.saturating_mul(3)/4{return Err("Профиль потребляет более 75% памяти Docker; уменьшите модель/бюджет или явно настройте Docker".into());}
    let running=d.call(&args(&["ps","--quiet","--no-trunc"]))?;let ids:Vec<_>=running.split_whitespace().collect();
    if ids.len()>64||ids.iter().any(|s|!hex(s)){return Err("Слишком много или некорректные контейнеры для preflight".into());}
    for id in ids {let v=inspect(d,"container",id)?;
        if p.current_engine.as_ref().is_some_and(|e|id==e.container_id&&v["Image"]!=e.image_id){return Err("Привязанная текущая модель изменилась; повторно проверьте профиль".into());}
        if model_container(&v,p){return Err("Другая локальная модель уже запущена. Переключите её явно; Atomic Agent не остановит Strata и не запустит второй GGUF автоматически.".into());}}
    Ok(())
}
fn create_args(lease:&Lease)->Result<Vec<String>,String>{
    lease.validate()?;let p=&lease.profile;let source=mount_source(&p.file.selection.path)?;let mut a=args(&["create","--pull=never","--name",&lease.container(),"--network",&lease.network(),"--publish",&format!("127.0.0.1:{}:8080",p.port),"--read-only","--user","65534:65534","--cap-drop","ALL","--security-opt","no-new-privileges:true","--pids-limit","128","--cpus",&p.cpus.to_string(),"--memory",&format!("{}m",p.memory_mib),"--memory-swap",&format!("{}m",p.memory_mib),"--shm-size","64m","--tmpfs","/tmp:rw,noexec,nosuid,size=64m","--dns","127.0.0.1","--log-driver","json-file","--log-opt","max-size=1m","--log-opt","max-file=1","--mount",&format!("type=bind,src={source},dst=/models/model.gguf,readonly"),"--entrypoint","/opt/llama/llama-server"]);
    for (k,v) in lease.labels(){a.extend(args(&["--label",&format!("{k}={v}")]));}
    a.push(p.adapter.image_id.clone());a.extend(args(&["--model","/models/model.gguf","--alias",MODEL_ID,"--host","0.0.0.0","--port","8080","--ctx-size",&p.context.to_string(),"--n-gpu-layers","0","--parallel","1","--threads",&p.cpus.to_string(),"--offline","--no-ui-mcp-proxy","--no-webui","--chat-template-kwargs","{\"enable_thinking\":false}"]));Ok(a)
}
pub struct Started {pub lease:Lease,pub endpoint:String,pub notice:String,_file:File}
#[derive(Debug)] pub struct StartError {pub message:String,pub lease:Option<Lease>}
/// Creates only this profile's isolated network/container. Never pulls or stops other services.
pub fn start(prepared:Prepared,cancel:&AtomicBool)->Result<Started,StartError>{
    let _=(prepared,cancel);
    Err(StartError{message:"Нужно предварительное сохранение lease через start_with_journal".into(),lease:None})
}
/// The journal must atomically persist the lease before ANY Docker mutation.
pub fn start_with_journal(prepared:Prepared,cancel:&AtomicBool,journal:impl FnMut(&Lease)->Result<(),String>)->Result<Started,StartError>{
    start_using(&LocalDocker,prepared,cancel,journal)
}
fn start_using(d:&impl Docker,prepared:Prepared,cancel:&AtomicBool,mut journal:impl FnMut(&Lease)->Result<(),String>)->Result<Started,StartError>{
    let p=&prepared.profile;
    let initial=||->Result<(),String>{prepared.revalidate()?;preflight(d,p)?;if cancel.load(Ordering::Relaxed){return Err("Активация GGUF отменена".into());}Ok(())};
    initial().map_err(|message|StartError{message,lease:None})?;
    let lease=Lease{profile:p.clone(),nonce:format!("{}{}",uuid::Uuid::new_v4().simple(),uuid::Uuid::new_v4().simple()),profile_hash:profile_hash(p).map_err(|message|StartError{message,lease:None})?,model_sha256:prepared.sha256.clone()};
    journal(&lease).map_err(|_|StartError{message:"Lease GGUF не сохранён; создание и запуск не выполнялись".into(),lease:None})?;
    if cancel.load(Ordering::Relaxed){return Err(StartError{message:"Активация отменена после сохранения lease; ресурсы не создавались".into(),lease:Some(lease)});}
    let activate=||->Result<(),String>{
        let mut network=args(&["network","create","--driver","bridge","--internal"]);
        for (k,v) in lease.labels(){network.extend(args(&["--label",&format!("{k}={v}")]));}network.push(lease.network());d.call(&network)?;
        let created_network=inspect(d,"network",&lease.network())?;
        if !owned_labels(&created_network,&lease,false)||created_network["Internal"]!=true||created_network["Driver"]!="bridge" {return Err("Сеть GGUF не прошла проверку изоляции/владения".into());}
        prepared.revalidate()?;d.call(&create_args(&lease)?)?;
        let created=inspect(d,"container",&lease.container())?;
        let created_id=created["Id"].as_str().filter(|id|hex(id)).ok_or("Нет immutable ID контейнера")?;
        if !owned_container(&created,&lease){return Err("Созданный контейнер не прошёл проверку владения/монтажа".into());}
        prepared.revalidate()?;if cancel.load(Ordering::Relaxed){return Err("Активация GGUF отменена; собственный lease сохранён для очистки".into());}
        d.call(&args(&["start",created_id]))?;
        let client=reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(2)).build().map_err(|_|"Нет HTTP-клиента readiness")?;
        let began=Instant::now();
        while began.elapsed()<Duration::from_secs(180){
            if cancel.load(Ordering::Relaxed){return Err("Ожидание GGUF отменено; проверьте и остановите только его lease".into());}
            if let Ok(response)=client.get(format!("http://127.0.0.1:{}/health",p.port)).send(){if response.status().is_success(){
                if let Ok(response)=client.get(format!("http://127.0.0.1:{}/v1/models",p.port)).send(){if response.status().is_success(){let mut raw=Vec::new();if response.take(65537).read_to_end(&mut raw).is_ok()&&raw.len()<=65536 {if let Ok(v)=serde_json::from_slice::<Value>(&raw){if v["data"].as_array().is_some_and(|models|models.iter().any(|m|m["id"]==MODEL_ID)){let actual=inspect(d,"container",created_id)?;if actual["Id"]!=created_id||!owned_container(&actual,&lease)||actual["State"]["Running"]!=true{return Err("Ownership/running GGUF изменился перед readiness".into());}return Ok(());}}}}}
            }}
            let v=inspect(d,"container",created_id)?;if v["Id"]!=created_id||!owned_container(&v,&lease){return Err("Контейнер GGUF изменился во время readiness".into());}
            if v["State"]["Running"]!=true{return Err("CPU runtime завершился: возможны неподдерживаемая архитектура/квантизация GGUF или недостаток памяти. Совместимость не подтверждена.".into());}
            thread::sleep(Duration::from_millis(250));
        }Err("Модель не стала готова за 180 секунд. CPU может быть медленным; совместимость и загрузка не подтверждены.".into())
    };
    activate().map_err(|message|StartError{message,lease:Some(lease.clone())})?;
    Ok(Started{lease,endpoint:prepared.plan.endpoint,notice:prepared.plan.notice,_file:prepared.file})
}
/// Recover only an existing, exactly owned container; never creates/replays activation.
pub fn resume_existing(lease:Lease,cancel:&AtomicBool)->Result<Started,StartError>{
    resume_using(&LocalDocker,lease,cancel)
}
fn resume_using(d:&impl Docker,lease:Lease,cancel:&AtomicBool)->Result<Started,StartError>{
    let recover=||->Result<Prepared,String>{
        lease.validate()?;
        lease.profile.file.reinspect()?;
        let listed=d.call(&args(&["container","ls","--all","--no-trunc","--filter",&format!("name=^/{}$",lease.container()),"--format","{{.ID}}"] ))?;
        let ids:Vec<_>=listed.split_whitespace().collect();
        if ids.len()!=1||!hex(ids[0]){return Err("Сохранённый контейнер отсутствует или неоднозначен; автоматическое создание запрещено".into());}
        let id=ids[0];let v=inspect(d,"container",id)?;
        if v["Id"]!=id||!owned_container(&v,&lease){return Err("Контейнер не соответствует сохранённому lease".into());}
        let n=inspect(d,"network",&lease.network())?;
        if !owned_labels(&n,&lease,false)||n["Internal"]!=true||n["Driver"]!="bridge"{return Err("Сеть сохранённого GGUF изменилась".into());}
        let running=v["State"]["Running"]==true;
        let prepared=if running {
            // Adoption of an already running instance is metadata/live ownership only,
            // not a new SHA/integrity assertion. A stopped model is always hashed below.
            let file=hold(Path::new(&lease.profile.file.selection.path))?;let identity=identity(&file)?;
            let p=Prepared{profile:lease.profile.clone(),plan:plan(&lease.profile)?,file,identity,sha256:lease.model_sha256.clone()};p.revalidate()?;p
        }else{
            let p=prepare(lease.profile.clone(),cancel,|_,_|{})?;
            if p.sha256()!=lease.model_sha256(){return Err("GGUF SHA изменился; сохранённый lease не активируется".into());}p
        };
        if cancel.load(Ordering::Relaxed){return Err("Восстановление GGUF отменено".into());}
        if !running{
            // Competing models are checked only before restarting this stopped model.
            preflight(d,&lease.profile)?;prepared.revalidate()?;
            let again=inspect(d,"container",id)?;
            if again["Id"]!=id||!owned_container(&again,&lease){return Err("Контейнер изменился перед восстановлением".into());}
            d.call(&args(&["start",id]))?;
        }
        let began=Instant::now();
        while began.elapsed()<Duration::from_secs(180){
            if cancel.load(Ordering::Relaxed){return Err("Ожидание восстановления отменено; lease сохранён".into());}
            let actual=inspect(d,"container",id)?;
            if actual["Id"]!=id||!owned_container(&actual,&lease)||actual["State"]["Running"]!=true{return Err("Сохранённый CPU runtime завершился или изменился".into());}
            if live_ready(&lease.profile){prepared.revalidate()?;return Ok(prepared);}
            thread::sleep(Duration::from_millis(250));
        }
        Err("CPU runtime не стал готов за 180 секунд".into())
    };
    let prepared=recover().map_err(|message|StartError{message,lease:Some(lease.clone())})?;
    Ok(Started{lease,endpoint:prepared.plan.endpoint,notice:prepared.plan.notice,_file:prepared.file})
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum RuntimeState { Missing, Created, Running, Ready, Stopped }
#[derive(Clone, Debug)]
pub struct Status {pub state:RuntimeState,pub endpoint:String,pub notice:String}
/// Read-only live status, never a ready.json assertion. A Ready result does not
/// rehash weights after a GUI restart and does not certify model behaviour.
pub fn status(lease:&Lease)->Result<Status,String>{
    lease.validate()?;lease.profile.file.reinspect()?;let d=LocalDocker;
    let listed=d.call(&args(&["container","ls","--all","--no-trunc","--filter",&format!("name=^/{}$",lease.container()),"--format","{{.ID}}"] ))?;
    let ids:Vec<_>=listed.split_whitespace().collect();
    if ids.len()>1||ids.iter().any(|id|!hex(id)){return Err("Неоднозначный статус собственного GGUF".into());}
    let plan=plan(&lease.profile)?;
    let state=if ids.is_empty(){RuntimeState::Missing}else{
        let v=inspect(&d,"container",ids[0])?;
        if !owned_container(&v,lease)||v["Id"].as_str()!=Some(ids[0]){return Err("Контейнер не соответствует lease; он не изменялся".into());}
        if v["State"]["Running"]==true {
            if live_ready(&lease.profile){RuntimeState::Ready}else{RuntimeState::Running}
        }else if v["State"]["Status"]=="created"{RuntimeState::Created}else{RuntimeState::Stopped}
    };
    Ok(Status{state,endpoint:plan.endpoint,notice:plan.notice})
}
fn live_ready(p:&Profile)->bool{
    let Ok(http)=reqwest::blocking::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(2)).build() else{return false;};
    let Ok(response)=http.get(format!("http://127.0.0.1:{}/health",p.port)).send() else{return false;};if !response.status().is_success(){return false;}
    let Ok(response)=http.get(format!("http://127.0.0.1:{}/v1/models",p.port)).send() else{return false;};if !response.status().is_success(){return false;}
    let mut raw=Vec::new();if response.take(65537).read_to_end(&mut raw).is_err()||raw.len()>65536{return false;}
    serde_json::from_slice::<Value>(&raw).is_ok_and(|v|v["data"].as_array().is_some_and(|models|models.iter().any(|m|m["id"]==MODEL_ID)))
}
/// Stop means profile-specific teardown, not a stop of the current Strata/provider.
pub fn stop(lease:&Lease)->Result<(),String>{teardown(lease)}
/// No name-only destruction: both container and network must match the lease.
pub fn teardown(lease:&Lease)->Result<(),String>{teardown_with(&LocalDocker,lease)}
fn teardown_with(d:&impl Docker,lease:&Lease)->Result<(),String>{
    lease.validate()?;
    let listed=d.call(&args(&["container","ls","--all","--no-trunc","--filter",&format!("name=^/{}$",lease.container()),"--format","{{.ID}}"] ))?;
    let ids:Vec<_>=listed.split_whitespace().collect();
    if ids.len()>1||ids.iter().any(|id|!hex(id)){return Err("Неоднозначный контейнер lease; очистка запрещена".into());}
    // Missing is established by successful exact-name listings, never an inspect error.
    let listed_network=d.call(&args(&["network","ls","--no-trunc","--filter",&format!("name=^{}$",lease.network()),"--format","{{.ID}}"] ))?;
    let networks:Vec<_>=listed_network.split_whitespace().collect();
    if networks.len()>1||networks.iter().any(|id|!hex(id)){return Err("Неоднозначная сеть lease; очистка запрещена".into());}
    if networks.is_empty(){
        if ids.is_empty(){return Ok(());}
        return Err("Контейнер существует без сети lease; очистка запрещена".into());
    }
    let network=inspect(d,"network",networks[0])?;
    if network["Id"].as_str()!=Some(networks[0])||network["Name"]!=lease.network(){return Err("Identity сети lease изменился".into());}
    let network_id=network["Id"].as_str().filter(|id|hex(id)).ok_or("Нет immutable ID сети")?.to_owned();
    if !owned_labels(&network,lease,false)||network["Internal"]!=true||network["Driver"]!="bridge"{return Err("Сеть не принадлежит lease; очистка запрещена".into());}
    if ids.is_empty(){
        if network["Containers"].as_object().is_none_or(|m|!m.is_empty()){return Err("В сети есть контейнер; очистка запрещена".into());}
        d.call(&args(&["network","rm",&network_id]))?;return Ok(());
    }
    let container=inspect(d,"container",ids[0])?;
    if container["Id"].as_str()!=Some(ids[0]){return Err("Identity контейнера изменился".into());}
    if !owned_container(&container,lease)||!owned_labels(&network,lease,false)||network["Internal"]!=true||network["Driver"]!="bridge" {return Err("Чужие или изменённые Docker-ресурсы не останавливались".into());}
    let endpoints=network["Containers"].as_object().ok_or("Нет списка участников сети")?;
    if endpoints.keys().any(|id|container["Id"].as_str()!=Some(id.as_str())){return Err("В сети есть чужой контейнер; очистка остановлена".into());}
    if container["State"]["Running"]==true {d.call(&args(&["stop","--time","5",ids[0]]))?;}
    let again=inspect(d,"container",ids[0])?;if again["Id"].as_str()!=Some(ids[0])||!owned_container(&again,lease)||again["State"]["Running"]==true{return Err("Контейнер изменился или не остановился; удаление запрещено".into());}
    d.call(&args(&["rm",ids[0]]))?;
    let network=inspect(d,"network",&network_id)?;if network["Id"]!=network_id||!owned_labels(&network,lease,false)||network["Containers"].as_object().is_none_or(|m|!m.is_empty()){return Err("Сеть изменилась; удаление запрещено".into());}
    d.call(&args(&["network","rm",&network_id]))?;Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::RefCell,collections::VecDeque,path::PathBuf};
    struct Temp(PathBuf);
    impl Temp {fn new()->Self{let p=std::env::temp_dir().join(format!("atomic-gguf-runtime-{}",uuid::Uuid::new_v4().simple()));fs::create_dir(&p).unwrap();Self(p)}}
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    fn text(b:&mut Vec<u8>,s:&str){b.extend_from_slice(&(s.len() as u64).to_le_bytes());b.extend_from_slice(s.as_bytes());}
    fn fixture()->Vec<u8>{
        let mut b=b"GGUF".to_vec();b.extend_from_slice(&3u32.to_le_bytes());b.extend_from_slice(&1u64.to_le_bytes());b.extend_from_slice(&1u64.to_le_bytes());
        text(&mut b,"general.architecture");b.extend_from_slice(&8u32.to_le_bytes());text(&mut b,"qwen2");
        text(&mut b,"weight");b.extend_from_slice(&1u32.to_le_bytes());b.extend_from_slice(&1u64.to_le_bytes());b.extend_from_slice(&0u32.to_le_bytes());b.extend_from_slice(&0u64.to_le_bytes());b.resize((b.len()+31)&!31,0);b.extend([0;4]);b
    }
    fn profile(t:&Temp)->Profile{
        let p=t.0.join("model with spaces.gguf");fs::write(&p,fixture()).unwrap();
        Profile{version:1,confirmed:true,file:LocalFileProfile::from_path(&p).unwrap(),adapter:AdapterApproval{image_id:format!("sha256:{}","a".repeat(64)),recipe_sha256:recipe_sha256(),runtime_archive_sha256:RUNTIME_ARCHIVE_SHA256.into()},instance_id:"b".repeat(32),port:18897,cpus:2,memory_mib:1024,context:2048,large_model_confirmed:false,current_engine:None}
    }
    fn lease(p:Profile)->Lease{let hash=profile_hash(&p).unwrap();Lease{profile:p,nonce:"c".repeat(64),profile_hash:hash,model_sha256:"d".repeat(64)}}
    fn labels(l:&Lease)->Value{Value::Object(l.labels().into_iter().map(|(k,v)|(k,json!(v))).collect())}
    fn image(p:&Profile)->Value{json!({"Id":p.adapter.image_id,"Os":"linux","Architecture":"amd64","Config":{"User":"65534:65534","Entrypoint":["/opt/llama/llama-server"],"Volumes":null}})}
    fn container(l:&Lease,running:bool)->Value{json!({"Id":"e".repeat(64),"Image":l.profile.adapter.image_id,"Name":format!("/{}",l.container()),"Config":{"User":"65534:65534","Entrypoint":["/opt/llama/llama-server"],"Labels":labels(l)},"State":{"Running":running},"Mounts":[{"Type":"bind","Source":l.profile.file.selection.path,"Destination":"/models/model.gguf","RW":false}],"HostConfig":{"ReadonlyRootfs":true,"Privileged":false,"CapDrop":["ALL"],"CapAdd":null,"Devices":null,"DeviceRequests":null,"SecurityOpt":["no-new-privileges:true"],"Memory":u64::from(l.profile.memory_mib)*MIB,"MemorySwap":u64::from(l.profile.memory_mib)*MIB,"PidsLimit":128,"NanoCpus":u64::from(l.profile.cpus)*1_000_000_000,"NetworkMode":l.network(),"PortBindings":{"8080/tcp":[{"HostIp":"127.0.0.1","HostPort":l.profile.port.to_string()}]}}})}
    fn network(l:&Lease,empty:bool)->Value{json!({"Id":"f".repeat(64),"Name":l.network(),"Labels":labels(l),"Internal":true,"Driver":"bridge","Containers":if empty{json!({})}else{json!({"e".repeat(64):{}})}})}
    struct Mock{replies:RefCell<VecDeque<String>>,calls:RefCell<Vec<Vec<String>>>}
    impl Mock{fn new(replies:Vec<String>)->Self{Self{replies:RefCell::new(replies.into()),calls:RefCell::new(Vec::new())}}}
    impl Docker for Mock{fn call(&self,a:&[String])->Result<String,String>{self.calls.borrow_mut().push(a.to_vec());self.replies.borrow_mut().pop_front().ok_or("unexpected Docker call".into())}}
    fn inspected(v:Value)->String{json!([v]).to_string()}
    #[test]fn fixed_argv_mounts_only_selected_file_and_never_uses_shell_env_or_gpu(){
        let t=Temp::new();let l=lease(profile(&t));let a=create_args(&l).unwrap();
        assert_eq!(a[0],"create");assert!(a.contains(&"--pull=never".into()));assert_eq!(a.iter().filter(|v|v.as_str()=="--mount").count(),1);
        assert!(a.iter().any(|v|v.starts_with("type=bind,src=")&&v.ends_with(",dst=/models/model.gguf,readonly")));
        assert!(a.iter().any(|v|v=="127.0.0.1:18897:8080"));assert!(a.windows(2).any(|p|p==["--cap-drop","ALL"]));
        for forbidden in ["--privileged","--gpus","--device","--env","--env-file","--volume","-v","--network=host","--restart","sh","bash","cmd","powershell"]{assert!(!a.iter().any(|v|v==forbidden),"{forbidden}");}
        assert!(a.windows(2).any(|p|p==["--n-gpu-layers","0"]));assert!(!a.iter().any(|v|v.contains("docker.sock")));
        assert!(plan(&l.profile).unwrap().notice.contains("CPU-only"));
    }
    #[test]fn preparation_hashes_once_and_identity_revalidation_does_not_read_weights_again(){
        use std::io::Seek;
        let t=Temp::new();let p=profile(&t);let mut progress=0;let mut prepared=prepare(p,&AtomicBool::new(false),|n,_|progress=n).unwrap();
        assert_eq!(progress,prepared.profile.file.selection.bytes);assert_eq!(prepared.sha256(),format!("{:x}",Sha256::digest(fixture())));
        let pos=prepared.file.stream_position().unwrap();prepared.revalidate().unwrap();assert_eq!(prepared.file.stream_position().unwrap(),pos);
    }
    #[test]fn cpu_budget_large_custom_architecture_and_provenance_fail_before_hash_or_docker(){
        let t=Temp::new();let mut p=profile(&t);p.confirmed=false;assert!(plan(&p).is_err());p.confirmed=true;
        p.file.selection.architecture="qwen4exp".into();assert!(plan(&p).unwrap_err().contains("Strata"));p.file.selection.architecture="llama".into();
        p.file.selection.bytes=38*1024*MIB;p.memory_mib=49152;assert!(plan(&p).unwrap_err().contains("Большая модель"));p.large_model_confirmed=true;p.memory_mib=1024;assert!(plan(&p).unwrap_err().contains("CPU/RAM"));
        p=profile(&t);p.adapter.recipe_sha256="0".repeat(64);assert!(plan(&p).is_err());
        p=profile(&t);p.adapter.image_id="ubuntu:latest".into();assert!(plan(&p).is_err());
        p=profile(&t);p.file.selection.path.push_str(",dst=/private");assert!(plan(&p).is_err());
    }
    #[test]fn cancelled_prepare_and_replaced_or_reparse_model_never_activate(){
        let t=Temp::new();let p=profile(&t);assert!(prepare(p.clone(),&AtomicBool::new(true),|_,_|{}).is_err());
        let prepared=prepare(p.clone(),&AtomicBool::new(false),|_,_|{}).unwrap();
        #[cfg(unix)] {fs::write(&p.file.selection.path,b"changed").unwrap();assert!(prepared.revalidate().is_err());}
        #[cfg(windows)] {assert!(fs::write(&p.file.selection.path,b"changed").is_err());}
        drop(prepared);
        #[cfg(unix)] {let p=profile(&t);let source=PathBuf::from(&p.file.selection.path);let moved=t.0.join("elsewhere.gguf");fs::rename(&source,&moved).unwrap();std::os::unix::fs::symlink(&moved,&source).unwrap();assert!(prepare(p,&AtomicBool::new(false),|_,_|{}).is_err());}
    }
    #[test]fn existing_gateway_is_allowed_but_bound_strata_or_llama_refuses_second_model(){
        let t=Temp::new();let mut p=profile(&t);let gateway=json!({"Id":"e".repeat(64),"Image":format!("sha256:{}","f".repeat(64)),"State":{"Running":true},"Config":{"Entrypoint":["python3"],"Cmd":["proxy_v2.py"]}});
        let d=Mock::new(vec![inspected(image(&p)),(8*1024*MIB).to_string(),"e".repeat(64),inspected(gateway.clone())]);preflight(&d,&p).unwrap();assert_eq!(d.calls.borrow().len(),4);
        p.current_engine=Some(EngineBinding{container_id:"e".repeat(64),image_id:format!("sha256:{}","f".repeat(64))});
        let d=Mock::new(vec![inspected(image(&p)),(8*1024*MIB).to_string(),"e".repeat(64),inspected(gateway)]);assert!(preflight(&d,&p).unwrap_err().contains("Другая локальная модель"));
        let c=container(&lease(p.clone()),true);assert!(model_container(&c,&p));assert!(d.calls.borrow().iter().all(|a|matches!(a[0].as_str(),"image"|"info"|"ps"|"container")));
    }
    #[test]fn teardown_never_stops_foreign_resources_or_network_members(){
        let t=Temp::new();let l=lease(profile(&t));let mut foreign=container(&l,true);foreign["Config"]["Labels"]["com.mintcandy.gguf.lease"]=json!("other");
        let d=Mock::new(vec!["e".repeat(64),"f".repeat(64),inspected(network(&l,false)),inspected(foreign)]);assert!(teardown_with(&d,&l).is_err());assert!(d.calls.borrow().iter().all(|a|!matches!(a[0].as_str(),"stop"|"rm")));
        let mut n=network(&l,false);n["Containers"]["f".repeat(64)]=json!({});let d=Mock::new(vec!["e".repeat(64),"f".repeat(64),inspected(n),inspected(container(&l,true))]);assert!(teardown_with(&d,&l).is_err());assert!(d.calls.borrow().iter().all(|a|!matches!(a[0].as_str(),"stop"|"rm")));
    }
    #[test]fn exact_owned_teardown_and_network_only_failed_prepare_are_scoped(){
        let t=Temp::new();let l=lease(profile(&t));let d=Mock::new(vec!["e".repeat(64),"f".repeat(64),inspected(network(&l,false)),inspected(container(&l,true)),String::new(),inspected(container(&l,false)),String::new(),inspected(network(&l,true)),String::new()]);teardown_with(&d,&l).unwrap();
        for call in d.calls.borrow().iter().filter(|a|matches!(a[0].as_str(),"stop"|"rm")){assert!(call.contains(&"e".repeat(64)));assert!(!call.contains(&"--force".into()));}
        let d=Mock::new(vec![String::new(),"f".repeat(64),inspected(network(&l,true)),String::new()]);teardown_with(&d,&l).unwrap();assert_eq!(d.calls.borrow().last().unwrap(),&args(&["network","rm",&"f".repeat(64)]));
    }
    #[test]fn changed_mount_security_port_budget_or_malformed_inspect_is_not_owned(){
        let t=Temp::new();let l=lease(profile(&t));let original=container(&l,true);assert!(owned_container(&original,&l));
        for (pointer,value) in [
            ("/Mounts/0/RW",json!(true)),("/HostConfig/Privileged",json!(true)),
            ("/HostConfig/CapAdd",json!("ALL")),("/HostConfig/Memory",json!(0)),
            ("/HostConfig/PortBindings/8080~1tcp/0/HostIp",json!("0.0.0.0")),
            ("/HostConfig/NetworkMode",json!("host")),("/Config/User",json!("0:0"))] {
            let mut changed=original.clone();*changed.pointer_mut(pointer).unwrap()=value;assert!(!owned_container(&changed,&l),"{pointer}");
        }
        let mut changed=image(&l.profile);changed["Config"]["Volumes"]=json!("malformed");assert!(!image_ok(&changed,&l.profile.adapter));
    }

    #[test]fn journal_failure_and_cancellation_cannot_create_resources(){
        let t=Temp::new();let p=profile(&t);let prepared=prepare(p.clone(),&AtomicBool::new(false),|_,_|{}).unwrap();
        let d=Mock::new(vec![inspected(image(&p)),(8*1024*MIB).to_string(),String::new()]);
        let error=start_using(&d,prepared,&AtomicBool::new(false),|lease|{assert!(lease.matches_profile(&p));Err("disk full".into())}).err().unwrap();
        assert!(error.lease.is_none());assert_eq!(d.calls.borrow().len(),3);
        assert!(d.calls.borrow().iter().all(|a|matches!(a[0].as_str(),"image"|"info"|"ps")));
        let prepared=prepare(p.clone(),&AtomicBool::new(false),|_,_|{}).unwrap();let cancel=AtomicBool::new(false);
        let d=Mock::new(vec![inspected(image(&p)),(8*1024*MIB).to_string(),String::new()]);
        let error=start_using(&d,prepared,&cancel,|_|{assert_eq!(d.calls.borrow().len(),3);cancel.store(true,Ordering::Relaxed);Ok(())}).err().unwrap();
        assert!(error.lease.is_some());assert_eq!(d.calls.borrow().len(),3);
        let empty=Mock::new(vec![String::new(),String::new()]);teardown_with(&empty,error.lease.as_ref().unwrap()).unwrap();assert_eq!(empty.calls.borrow().len(),2);
    }
    #[test]fn recovery_missing_or_changed_file_never_creates_or_starts(){
        let t=Temp::new();let p=profile(&t);let prepared=prepare(p.clone(),&AtomicBool::new(false),|_,_|{}).unwrap();let mut l=lease(p);l.model_sha256=prepared.sha256().into();drop(prepared);
        let d=Mock::new(vec![String::new()]);assert!(resume_using(&d,l.clone(),&AtomicBool::new(false)).is_err());assert_eq!(d.calls.borrow().len(),1);
        l.profile.file.selection.bytes+=1;let d=Mock::new(vec![]);assert!(resume_using(&d,l,&AtomicBool::new(false)).is_err());assert!(d.calls.borrow().is_empty());
    }

    #[test]fn persisted_journal_precedes_first_mutation_and_stopped_recovery_rehashes(){
        let t=Temp::new();let p=profile(&t);let prepared=prepare(p.clone(),&AtomicBool::new(false),|_,_|{}).unwrap();
        let d=Mock::new(vec![inspected(image(&p)),(8*1024*MIB).to_string(),String::new()]);
        let persisted=std::cell::Cell::new(false);
        let error=start_using(&d,prepared,&AtomicBool::new(false),|_|{assert_eq!(d.calls.borrow().len(),3);persisted.set(true);Ok(())}).err().unwrap();
        assert!(persisted.get());assert!(error.lease.is_some());assert_eq!(d.calls.borrow()[3][..2],["network","create"]);
        let l=lease(p);let d=Mock::new(vec!["e".repeat(64),inspected(container(&l,false)),inspected(network(&l,false))]);
        assert!(resume_using(&d,l,&AtomicBool::new(false)).err().unwrap().message.contains("SHA"));
        assert!(d.calls.borrow().iter().all(|a|!matches!(a[0].as_str(),"start"|"create")));
    }

    #[test]fn both_resources_absent_is_idempotent_but_partial_or_unknown_is_not(){
        let t=Temp::new();let l=lease(profile(&t));
        for _ in 0..2{let d=Mock::new(vec![String::new(),String::new()]);teardown_with(&d,&l).unwrap();assert_eq!(d.calls.borrow().len(),2);}
        let d=Mock::new(vec!["e".repeat(64),String::new()]);assert!(teardown_with(&d,&l).is_err());assert_eq!(d.calls.borrow().len(),2);
        let d=Mock::new(vec![String::new()]);assert!(teardown_with(&d,&l).is_err());
        let d=Mock::new(vec![String::new(),"f".repeat(64)]);assert!(teardown_with(&d,&l).is_err());
    }

    #[test]fn desktop_windows_mapping_is_exact_and_rejects_ambiguous_paths(){
        let fixture=format!(r"\\?\{}:\models\my model.gguf",char::from(b'D'));let native=windows_mount_path(&fixture).unwrap();
        assert_eq!(native,windows_mount_path("/run/desktop/mnt/host/d/models/my model.gguf").unwrap());
        assert_ne!(Some(native.clone()),windows_mount_path("/run/desktop/mnt/host/e/models/my model.gguf"));
        assert_ne!(Some(native.clone()),windows_mount_path("/run/desktop/mnt/host/d/models/my model.gguf.sibling"));
        for path in ["/run/desktop/mnt/host/dd/models/m.gguf","/run/desktop/mnt/host/d//m.gguf","/run/desktop/mnt/host/d/a/../m.gguf","/run/desktop/mnt/host/d/./m.gguf","/run/desktop/mnt/host/d/m.gguf:ads",r"\\server\share\m.gguf",r"\\?\UNC\server\m.gguf","/run/desktop/mnt/host/d/models/m.gguf."]{assert!(windows_mount_path(path).is_none(),"{path}");}
    }

}
