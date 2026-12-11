//! Opt-in local container startup. Profiles are application data, never model tools.
use serde::Deserialize;
use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Profile {
    provider: String,
    engine: String,
    containers: Vec<String>,
}
fn provider_url(value: &str) -> Result<reqwest::Url, String> {
    let u = reqwest::Url::parse(value).map_err(|_| "Некорректный локальный provider")?;
    if u.scheme() != "http"
        || u.host_str() != Some("127.0.0.1")
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
        || u.path().trim_end_matches('/') != "/v1"
    {
        return Err("Профиль допускает только HTTP 127.0.0.1 /v1 без credentials".into());
    }
    Ok(u)
}
fn name(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}
fn no_links(p: &Path) -> Result<(), String> {
    for a in p.ancestors() {
        match fs::symlink_metadata(a) {
            Ok(m) => {
                if m.file_type().is_symlink() {
                    return Err("Ссылки в профиле runtime запрещены".into());
                }
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    if m.file_attributes() & 0x400 != 0 {
                        return Err("Reparse point в runtime запрещён".into());
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err("Не удалось проверить runtime путь".into()),
        }
    }
    Ok(())
}
fn profile(data: &Path, provider: &str) -> Result<Profile, String> {
    provider_url(provider)?;
    let path = data.join("local-runtime.json");
    no_links(&path)?;
    if fs::metadata(&path)
        .map_err(|_| "Нет локального профиля запуска")?
        .len()
        > 16384
    {
        return Err("Слишком большой runtime профиль".into());
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)
        .map_err(|_| "Профиль не прочитан")?
        .take(16385)
        .read_to_end(&mut bytes)
        .map_err(|_| "Профиль не прочитан")?;
    if bytes.len() > 16384 {
        return Err("Слишком большой runtime профиль".into());
    }
    let p: Profile = serde_json::from_slice(&bytes).map_err(|_| "Некорректный runtime профиль")?;
    if p.provider != provider
        || !(3..=12).contains(&p.containers.len())
        || p.containers.first() != Some(&p.engine)
        || !p.containers.iter().all(|n| name(n))
        || (0..p.containers.len()).any(|i| p.containers[i + 1..].contains(&p.containers[i]))
    {
        return Err("Runtime профиль не соответствует provider или списку контейнеров".into());
    }
    Ok(p)
}
pub fn configured(data: &Path, provider: &str) -> bool {
    profile(data, provider).is_ok()
}
fn command(program: &str, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new(program);
    if program == "docker" && args.first() == Some(&"--host") {
        for key in ["DOCKER_HOST", "DOCKER_CONTEXT", "DOCKER_TLS_VERIFY", "DOCKER_CERT_PATH"] { c.env_remove(key); }
    }
    c.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    let mut child = c
        .spawn()
        .map_err(|_| "Не удалось запустить локальную службу")?;
    let out = child.stdout.take().ok_or("Нет вывода службы")?;
    let (tx, rx) = std::sync::mpsc::channel();
    thread::spawn(move || {
        use std::io::Read;
        let mut b = Vec::new();
        let result = out.take(262145).read_to_end(&mut b);
        let _ = tx.send((result, b));
    });
    let began = Instant::now();
    loop {
        if let Some(status) = child.try_wait().map_err(|_| "Ошибка ожидания Docker")?
        {
            if !status.success() {
                return Err(format!("Docker отклонил команду {}", args.first().copied().unwrap_or("unknown")));
            }
            break;
        }
        if began.elapsed() > Duration::from_secs(10) {
            let _ = child.kill();
            let _ = child.wait();
            return Err("Таймаут Docker команды".into());
        }
        thread::sleep(Duration::from_millis(50));
    }
    let (r, b) = rx
        .recv_timeout(Duration::from_secs(1))
        .map_err(|_| "Таймаут вывода Docker")?;
    r.map_err(|_| "Ошибка чтения Docker")?;
    if b.len() > 262144 {
        return Err("Вывод Docker превышает предел".into());
    }
    String::from_utf8(b).map_err(|_| "Некорректный вывод Docker".into())
}
fn loaded(provider: &str, model: &str) -> Result<bool, String> {
    let client = reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(2))
        .build()
        .map_err(|_| "Не удалось проверить provider")?;
    let r = match client
        .get(format!("{}/models", provider.trim_end_matches('/')))
        .send()
    {
        Ok(r) => r,
        Err(_) => return Ok(false),
    };
    if matches!(r.status().as_u16(), 401 | 403) {
        return Err(
            "Локальный provider требует авторизацию; runtime autostart не передаёт API-ключи"
                .into(),
        );
    }
    if !r.status().is_success() {
        return Ok(false);
    }
    use std::io::Read;
    let mut bytes = Vec::new();
    if r.take(262145).read_to_end(&mut bytes).is_err() || bytes.len() > 262144 {
        return Ok(false);
    }
    Ok(serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v["data"].as_array().cloned())
        .is_some_and(|items| {
            items.iter().any(|i| {
                i["id"] == model
                    && i.get("status")
                        .is_none_or(|s| s == "loaded" || s["value"] == "loaded")
            })
        }))
}
fn host_bind_path(value: &str) -> Result<PathBuf, String> {
    #[cfg(windows)]
    if let Some(tail) = value.strip_prefix("/run/desktop/mnt/host/") {
        let (drive, rest) = tail
            .split_once('/')
            .ok_or("Некорректный bind Docker Desktop")?;
        if drive.len() != 1
            || !drive.as_bytes()[0].is_ascii_alphabetic()
            || rest.split('/').any(|p| matches!(p, ".." | "." | ""))
        {
            return Err("Некорректный bind Docker Desktop".into());
        }
        return Ok(PathBuf::from(format!(
            "{}:/{}",
            drive.to_ascii_uppercase(),
            rest
        )));
    }
    Ok(PathBuf::from(value))
}
fn stale_ready(inspect: &Value) -> Result<Option<PathBuf>, String> {
    if inspect["state"]["Status"] != "exited" || inspect["state"]["Pid"].as_u64() != Some(0) {
        return Ok(None);
    }
    let cmd = inspect["cmd"].as_array().ok_or("Нет команды engine")?;
    if !cmd
        .windows(2)
        .any(|p| p[0] == "--ready-file" && p[1] == "/state/ready.json")
    {
        return Ok(None);
    }
    let mounts = inspect["mounts"].as_array().ok_or("Нет mounts engine")?;
    let matches: Vec<_> = mounts
        .iter()
        .filter(|m| m["Destination"] == "/state")
        .collect();
    if matches.len() != 1 || matches[0]["Type"] != "bind" || matches[0]["RW"] != true {
        return Err("Engine /state должен быть отдельным RW bind".into());
    }
    let source = host_bind_path(matches[0]["Source"].as_str().ok_or("Нет пути state bind")?)?;
    if !source.is_absolute()
        || source.parent().is_none()
        || source.to_string_lossy().starts_with(['\\'])
        || source.to_string_lossy().starts_with("//")
        || source.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err("Нужен абсолютный локальный state bind".into());
    }
    no_links(&source)?;
    if !source.is_dir() {
        return Err("State bind не является каталогом".into());
    }
    let file = source.join("ready.json");
    no_links(&file)?;
    match fs::symlink_metadata(&file) {
        Ok(m) if m.is_file() => {
            single_link(&file)?;
            Ok(Some(file))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err("Ready marker не является обычным файлом".into()),
    }
}
fn backup_ready(file: &Path) -> Result<(), String> {
    no_links(file)?;
    single_link(file)?;
    let backup = file.with_file_name(format!(
        "ready.stale-{}-{}.json",
        chrono::Utc::now().format("%Y%m%dT%H%M%SZ"),
        uuid::Uuid::new_v4()
    ));
    if backup.exists() {
        return Err("Имя резервной копии ready занято".into());
    }
    fs::rename(file, backup).map_err(|_| "Не удалось сохранить старый ready marker".into())
}
fn single_link(file: &Path) -> Result<(), String> {
    let m = fs::symlink_metadata(file).map_err(|_| "Ready marker не прочитан")?;
    if !m.is_file() {
        return Err("Нужен обычный ready marker".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if m.nlink() != 1 {
            return Err("Hardlink ready marker запрещён".into());
        }
    }
    #[cfg(windows)]
    {
        use std::{
            ffi::c_void,
            os::windows::{fs::OpenOptionsExt, io::AsRawHandle},
        };
        #[repr(C)]
        #[derive(Default)]
        struct Info {
            attributes: u32,
            times: [u32; 6],
            volume: u32,
            high: u32,
            low: u32,
            links: u32,
            index_high: u32,
            index_low: u32,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetFileInformationByHandle(h: *mut c_void, p: *mut Info) -> i32;
        }
        let f = fs::OpenOptions::new()
            .read(true)
            .custom_flags(0x00200000)
            .open(file)
            .map_err(|_| "Ready marker недоступен")?;
        let mut info = Info::default();
        if unsafe { GetFileInformationByHandle(f.as_raw_handle(), &mut info) } == 0
            || info.links != 1
            || info.attributes & 0x400 != 0
        {
            return Err("Hardlink или reparse ready marker запрещён".into());
        }
    }
    Ok(())
}
fn inspect_engine(engine: &str) -> Result<Value, String> {
    let raw = command(
        "docker",
        &[
            "inspect",
            "--format",
            r#"{"state":{{json .State}},"cmd":{{json .Config.Cmd}},"mounts":{{json .Mounts}}}"#,
            engine,
        ],
    )?;
    serde_json::from_str(&raw).map_err(|_| "Некорректный inspect engine".into())
}

#[cfg(windows)]
struct StartupLock(*mut std::ffi::c_void);
#[cfg(windows)]
#[link(name = "kernel32")]
extern "system" {
    fn CreateMutexW(
        a: *const std::ffi::c_void,
        owner: i32,
        name: *const u16,
    ) -> *mut std::ffi::c_void;
    fn WaitForSingleObject(h: *mut std::ffi::c_void, ms: u32) -> u32;
    fn ReleaseMutex(h: *mut std::ffi::c_void) -> i32;
    fn CloseHandle(h: *mut std::ffi::c_void) -> i32;
}
#[cfg(windows)]
impl StartupLock {
    fn acquire(_data: &Path, provider: &str) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        let name = format!(
            "Local\\CandyRuntime-{:x}",
            Sha256::digest(provider.as_bytes())
        );
        let wide: Vec<_> = name.encode_utf16().chain(Some(0)).collect();
        unsafe {
            let h = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
            if h.is_null() {
                return Err("Не удалось создать runtime mutex".into());
            }
            let wait = WaitForSingleObject(h, 310000);
            if wait != 0 && wait != 0x80 {
                CloseHandle(h);
                return Err("Другой Atomic Agent запускает runtime; повторите позже".into());
            }
            Ok(Self(h))
        }
    }
}
#[cfg(windows)]
impl Drop for StartupLock {
    fn drop(&mut self) {
        unsafe {
            ReleaseMutex(self.0);
            CloseHandle(self.0);
        }
    }
}
#[cfg(not(windows))]
struct StartupLock(PathBuf);
#[cfg(not(windows))]
impl StartupLock {
    fn acquire(_data: &Path, provider: &str) -> Result<Self, String> {
        use sha2::{Digest, Sha256};
        let p = std::env::temp_dir().join(format!(
            "candy-runtime-{:x}.lock",
            Sha256::digest(provider.as_bytes())
        ));
        fs::OpenOptions::new().write(true).create_new(true).open(&p).map_err(|_|"Runtime уже запускается или остался lock; проверьте процесс перед ручным удалением lock")?;
        Ok(Self(p))
    }
}
#[cfg(not(windows))]
impl Drop for StartupLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

// Docker can answer info before its persisted containers become inspectable.
// Retry only reads. Never retry a start or marker mutation with unknown outcome.
fn await_inspect<T>(timeout: Duration, mut read: impl FnMut() -> Result<T, String>) -> Result<T, String> {
    let began = Instant::now();
    loop {
        match read() {
            Ok(value) => return Ok(value),
            Err(error) if began.elapsed() >= timeout => return Err(format!("Контейнеры Docker не готовы: {error}")),
            Err(_) => thread::sleep(Duration::from_millis(250)),
        }
    }
}

pub fn start(data: &Path, provider: &str, model: &str) -> Result<String, String> {
    let p = profile(data, provider)?;
    if model.is_empty() || model.len() > 128 {
        return Err("Не выбрана модель runtime".into());
    }
    if loaded(provider, model)? && p.containers.len() == 3 {
        return Ok("Локальная модель уже готова".into());
    }
    let _lock = StartupLock::acquire(data, &format!("{}|{}", p.engine, provider))?;
    if loaded(provider, model)? && p.containers.len() == 3 {
        return Ok("Локальная модель уже готова".into());
    }
    if command("docker", &["info", "--format", "{{.OSType}}"]).is_err() {
        #[cfg(windows)]
        {
            let exe = PathBuf::from(std::env::var_os("ProgramFiles").ok_or("Нет ProgramFiles")?)
                .join("Docker/Docker/Docker Desktop.exe");
            no_links(&exe)?;
            if !exe.is_file() {
                return Err("Docker Desktop не установлен".into());
            }
            use std::os::windows::process::CommandExt;
            Command::new(exe)
                .creation_flags(0x08000000)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|_| "Docker Desktop не запущен")?;
        }
        let began = Instant::now();
        loop {
            if command("docker", &["info", "--format", "{{.OSType}}"]).is_ok() {
                break;
            }
            if began.elapsed() >= Duration::from_secs(60) {
                return Err("Docker не готов через 60 секунд".into());
            }
            thread::sleep(Duration::from_secs(1));
        }
    }
    let inspect = await_inspect(Duration::from_secs(60), || {
        // Preflight every registered container before changing any marker or service.
        for container in p.containers.iter().skip(1) {
            command("docker", &["inspect", "--format", "{{.Id}}", container])?;
        }
        inspect_engine(&p.engine)
    })?;
    if let Some(file) = stale_ready(&inspect)? {
        let fresh = inspect_engine(&p.engine)?;
        if stale_ready(&fresh)? != Some(file.clone()) {
            return Err("Engine изменился во время проверки; ready не изменён".into());
        }
        backup_ready(&file)?;
    }
    for container in &p.containers {
        if container == &p.engine && inspect["state"]["Status"] == "running" {
            continue;
        }
        let running = command("docker", &["inspect", "--format", "{{.State.Running}}", container])?;
        if running.trim() != "true" {
            command("docker", &["start", container])?;
        }
    }
    let began = Instant::now();
    while began.elapsed() < Duration::from_secs(300) {
        if loaded(provider, model)? {
            return Ok("Локальная модель готова; контейнеры запущены".into());
        }
        thread::sleep(Duration::from_secs(1));
    }
    Err("Модель ещё не готова после 300 секунд; службы не перезапускались".into())
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct StopIdentity {
    id: String, name: String, image: String,
    entrypoint: Option<Vec<String>>, cmd: Option<Vec<String>>, running: bool,
}
fn stop_identity_valid(value: &StopIdentity, engine: &str) -> bool {
    fn hex(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) }
    fn executable(s: &str) -> bool {
        matches!(s.rsplit(['/', '\\']).next().unwrap_or(s), "strata" | "strata.exe" | "llama-server" | "llama-server.exe")
    }
    let entry = value.entrypoint.as_deref().unwrap_or(&[]);
    let cmd = value.cmd.as_deref().unwrap_or(&[]);
    let known = entry.first().is_some_and(|s| executable(s))
        || cmd.first().is_some_and(|s| executable(s))
        // The registered Strata service uses a Python launcher with an explicit engine path.
        || cmd.windows(2).any(|p| p[0] == "--engine" && executable(&p[1]));
    hex(&value.id) && value.name == format!("/{engine}")
        && value.image.strip_prefix("sha256:").is_some_and(hex) && known
}
fn stop_engine_using(engine: &str, mut docker: impl FnMut(&[&str]) -> Result<String, String>) -> Result<String, String> {
    const FORMAT: &str = r#"{"id":{{json .Id}},"name":{{json .Name}},"image":{{json .Image}},"entrypoint":{{json .Config.Entrypoint}},"cmd":{{json .Config.Cmd}},"running":{{json .State.Running}}}"#;
    fn read(raw: String) -> Result<StopIdentity, String> {
        if raw.len() > 16384 { return Err("Слишком большой inspect движка".into()); }
        serde_json::from_str(&raw).map_err(|_| "Некорректная идентичность движка".into())
    }
    let first = read(docker(&["container", "inspect", "--format", FORMAT, engine])?)?;
    if !stop_identity_valid(&first, engine) { return Err("Зарегистрированный контейнер не подтверждён как Strata/llama-server; остановка запрещена".into()); }
    if !first.running { return Ok("Зарегистрированный движок уже остановлен".into()); }
    let fresh = read(docker(&["container", "inspect", "--format", FORMAT, &first.id])?)?;
    let mut same = first.clone(); same.running = fresh.running;
    if fresh != same || !stop_identity_valid(&fresh, engine) { return Err("Движок изменился перед остановкой; команда не отправлена".into()); }
    if !fresh.running { return Ok("Зарегистрированный движок уже остановлен".into()); }
    let result = docker(&["stop", "--time", "5", &first.id]);
    // A timeout or nonzero exit has an unknown outcome. Inspect once; never retry stop.
    let actual = read(docker(&["container", "inspect", "--format", FORMAT, &first.id])?)?;
    same.running = actual.running;
    if actual != same || !stop_identity_valid(&actual, engine) { return Err("После команды идентичность движка не подтверждена; повторной остановки не было".into()); }
    if !actual.running { Ok("Зарегистрированный движок остановлен; остальные службы и данные сохранены".into()) }
    else if result.is_err() { Err("Результат остановки неизвестен, движок ещё работает; повторная команда не отправлялась".into()) }
    else { Err("Docker вернул управление, но движок ещё работает; повторная команда не отправлялась".into()) }
}
/// Explicit UI action only. Stops only the registered engine; never removes resources/data.
pub fn stop_engine(data: &Path, provider: &str, model: &str) -> Result<String, String> {
    let p = profile(data, provider)?;
    if model.is_empty() || model.len() > 128 || model.chars().any(char::is_control) { return Err("Не выбрана модель runtime".into()); }
    let _lock = StartupLock::acquire(data, &format!("{}|{}", p.engine, provider))?;
    if profile(data, provider)?.engine != p.engine { return Err("Профиль движка изменился во время ожидания; остановка запрещена".into()); }
    stop_engine_using(&p.engine, |args| {
        let endpoint = if cfg!(windows) { "npipe:////./pipe/dockerDesktopLinuxEngine" } else { "unix:///var/run/docker.sock" };
        let mut local = vec!["--host", endpoint]; local.extend_from_slice(args);
        command("docker", &local)
    })
}

#[cfg(test)]
mod stop_tests {
    use super::*;
    use std::collections::VecDeque;
    fn identity(running: bool) -> StopIdentity {
        StopIdentity { id: "a".repeat(64), name: "/engine".into(), image: format!("sha256:{}", "b".repeat(64)), entrypoint: Some(vec!["python3".into()]), cmd: Some(vec!["serve.server".into(), "--engine".into(), "/engine/strata".into()]), running }
    }
    fn raw(v: StopIdentity) -> String {
        serde_json::json!({"id":v.id,"name":v.name,"image":v.image,"entrypoint":v.entrypoint,"cmd":v.cmd,"running":v.running}).to_string()
    }
    #[test]
    fn exact_registered_identity_rejects_gateway_unknown_image_and_command_text() {
        let v = identity(true); assert!(stop_identity_valid(&v, "engine"));
        let mut bad = v.clone(); bad.name = "/gateway".into(); assert!(!stop_identity_valid(&bad, "engine"));
        let mut bad = v.clone(); bad.id = "engine".into(); assert!(!stop_identity_valid(&bad, "engine"));
        let mut bad = v.clone(); bad.image = "model:latest".into(); assert!(!stop_identity_valid(&bad, "engine"));
        let mut bad = v; bad.entrypoint = Some(vec!["sh".into()]); bad.cmd = Some(vec!["-c".into(), "echo strata".into()]); assert!(!stop_identity_valid(&bad, "engine"));
    }
    #[test]
    fn stop_uses_only_fresh_immutable_id_and_unknown_outcome_is_not_retried() {
        for fail in [false, true] {
            let mut replies = VecDeque::from([Ok(raw(identity(true))), Ok(raw(identity(true))), if fail { Err("timeout".into()) } else { Ok(String::new()) }, Ok(raw(identity(false)))]);
            let mut calls = Vec::new();
            let result = stop_engine_using("engine", |args| { calls.push(args.iter().map(|s|s.to_string()).collect::<Vec<_>>()); replies.pop_front().unwrap() });
            assert!(result.is_ok()); assert_eq!(calls.len(), 4);
            assert_eq!(calls[2], vec!["stop".into(), "--time".into(), "5".into(), "a".repeat(64)]);
            assert!(calls.iter().skip(1).all(|a| a.last() == Some(&"a".repeat(64))));
        }
    }
    #[test]
    fn stopped_is_idempotent_and_changed_or_unknown_identity_never_stops() {
        let mut calls = 0;
        assert!(stop_engine_using("engine", |_| { calls += 1; Ok(raw(identity(false))) }).is_ok()); assert_eq!(calls, 1);
        let mut changed = identity(true); changed.image = format!("sha256:{}", "c".repeat(64));
        let mut replies = VecDeque::from([Ok(raw(identity(true))), Ok(raw(changed))]); let mut calls = 0;
        assert!(stop_engine_using("engine", |_| { calls += 1; replies.pop_front().unwrap() }).is_err()); assert_eq!(calls, 2);
        assert!(stop_engine_using("engine", |_| Err("inspect unavailable".into())).is_err());
    }
    #[test]
    fn uncertain_stop_with_running_or_unreadable_result_is_never_retried() {
        for last in [Ok(raw(identity(true))), Err("inspect timeout".into())] {
            let mut replies = VecDeque::from([Ok(raw(identity(true))), Ok(raw(identity(true))), Err("stop timeout".into()), last]);
            let mut stops = 0;
            assert!(stop_engine_using("engine", |args| { if args[0] == "stop" { stops += 1; } replies.pop_front().unwrap() }).is_err());
            assert_eq!(stops, 1);
        }
    }
}

#[cfg(windows)]
#[test]
fn docker_desktop_state_bind_maps_only_local_drive_paths() {
    assert_eq!(
        host_bind_path("/run/desktop/mnt/host/d/llama/state").unwrap(),
        PathBuf::from(format!("{}:/llama/state", 'D'))
    );
    assert!(host_bind_path("/run/desktop/mnt/host/d/../outside").is_err());
    assert!(host_bind_path("/run/desktop/mnt/host/network/share").is_err());
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn docker_readiness_retries_only_inspect_and_has_a_bounded_failure() {
        let mut reads = 0;
        assert_eq!(await_inspect(Duration::from_secs(2), || {
            reads += 1;
            if reads < 3 { Err("starting".into()) } else { Ok("ready") }
        }).unwrap(), "ready");
        assert_eq!(reads, 3);
        let mut failed_reads = 0;
        let result: Result<(), String> = await_inspect(Duration::ZERO, || {
            failed_reads += 1;
            Err("inspect unavailable".into())
        });
        assert!(result.unwrap_err().contains("inspect unavailable"));
        assert_eq!(failed_reads, 1);
    }
    #[test]
    fn authorization_failures_are_explicit_without_starting_commands() {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}/v1", listener.local_addr().unwrap());
        let t = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let mut b = [0; 4096];
            let _ = s.read(&mut b);
            s.write_all(
                b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        });
        assert!(loaded(&address, "model")
            .unwrap_err()
            .contains("авторизацию"));
        t.join().unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn links_and_hardlinks_never_modify_external_marker() {
        use std::os::unix::fs::symlink;
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let outside = dir.join("original");
        let ready = dir.join("ready.json");
        fs::write(&outside, b"preserve").unwrap();
        symlink(&outside, &ready).unwrap();
        assert!(backup_ready(&ready).is_err());
        fs::remove_file(&ready).unwrap();
        fs::hard_link(&outside, &ready).unwrap();
        assert!(backup_ready(&ready).is_err());
        assert_eq!(fs::read(&outside).unwrap(), b"preserve");
        fs::remove_file(ready).unwrap();
        fs::remove_file(outside).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn profile_validation_is_exact_local_and_opt_in() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        assert!(!configured(&dir, "http://127.0.0.1:8088/v1"));
        fs::write(dir.join("local-runtime.json"),r#"{"provider":"http://127.0.0.1:8088/v1","engine":"engine","containers":["engine","front","gateway"]}"#).unwrap();
        assert!(configured(&dir, "http://127.0.0.1:8088/v1"));
        fs::write(dir.join("local-runtime.json"),r#"{"provider":"http://127.0.0.1:8088/v1","engine":"engine","containers":["engine","front","gateway","python","workspace"]}"#).unwrap();
        assert!(configured(&dir, "http://127.0.0.1:8088/v1"));
        fs::write(dir.join("local-runtime.json"),r#"{"provider":"http://127.0.0.1:8088/v1","engine":"engine","containers":["engine","front","gateway","engine"]}"#).unwrap();
        assert!(!configured(&dir, "http://127.0.0.1:8088/v1"));
        assert!(!configured(&dir, "http://localhost:8088/v1"));
        assert!(!configured(&dir, "https://example.com/v1"));
        assert!(!name("-bad"));
        assert!(!name("x;exec"));
        assert!(!name("../other"));
        fs::remove_file(dir.join("local-runtime.json")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn stale_marker_only_for_stopped_zero_pid_verified_bind() {
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let file = dir.join("ready.json");
        fs::write(&file, b"original marker").unwrap();
        let mut v = serde_json::json!({"state":{"Status":"running","Pid":123},"cmd":["engine","--ready-file","/state/ready.json"],"mounts":[{"Destination":"/state","Type":"bind","RW":true,"Source":dir}]});
        assert!(stale_ready(&v).unwrap().is_none());
        v["state"] = serde_json::json!({"Status":"exited","Pid":0});
        assert_eq!(stale_ready(&v).unwrap(), Some(file.clone()));
        v["mounts"][0]["RW"] = Value::Bool(false);
        assert!(stale_ready(&v).is_err());
        v["mounts"][0]["RW"] = Value::Bool(true);
        backup_ready(&file).unwrap();
        assert!(!file.exists());
        let backup = fs::read_dir(&dir).unwrap().next().unwrap().unwrap().path();
        assert_eq!(fs::read(&backup).unwrap(), b"original marker");
        fs::remove_file(backup).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
