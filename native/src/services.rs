//! Explicit startup of an existing, integrity-checked optional Docker installation.
//! No shell, browser, dependency installation or provider secret is used here.
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
struct Profile {
    install_dir: String,
    data_dir: String,
    workspace: String,
    provider: String,
    model: String,
    label: String,
    project: String,
    backend: String,
    port: u16,
    browser: bool,
    managed_model: bool,
    provider_loopback: bool,
    managed_model_path: String,
    managed_runtime_archive: String,
}
#[derive(Deserialize)]
struct Pointer {
    version: String,
    path: String,
}
#[derive(Deserialize)]
struct Manifest {
    format: u32,
    files: Vec<Entry>,
}
#[derive(Deserialize)]
struct Entry {
    path: String,
    bytes: u64,
    sha256: String,
}
struct Installation {
    profile: Profile,
    app: PathBuf,
    python: PathBuf,
}
fn existing() -> Result<Installation, String> {
    let local = std::env::var_os("LOCALAPPDATA")
        .ok_or("Локальные службы доступны только для существующей установки Windows")?;
    load(&PathBuf::from(local).join("AtomicAgent/launcher.json"))
}

/// Initial native defaults only. The caller must preserve any existing native choices.
/// Authentication, when configured, stays inside the installed gateway.
pub fn connection_defaults() -> Result<crate::types::Config, String> {
    let installation = existing()?;
    let p = installation.profile;
    Ok(crate::types::Config {
        provider: format!("http://127.0.0.1:{}/v1", p.port),
        gateway: format!("http://127.0.0.1:{}", p.port),
        workspace: p.workspace,
        model: p.model,
        auto_updates: true,
        api_key_file: String::new(),
        ..crate::types::Config::default()
    })
}

fn hex(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn version(s: &str) -> bool {
    s.len() <= 32
        && s.split('.').count() == 3
        && s.split('.').all(|p| {
            !p.is_empty()
                && p.len() <= 5
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
        })
}
fn linked(meta: &fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        }
    }
    false
}
fn safe(path: &Path) -> Result<(), String> {
    for part in path.ancestors() {
        let meta =
            fs::symlink_metadata(part).map_err(|_| "Путь установленного приложения недоступен")?;
        if linked(&meta) {
            return Err("Ссылки и junction в установке запрещены".into());
        }
    }
    Ok(())
}
fn read(path: &Path, limit: u64) -> Result<Vec<u8>, String> {
    safe(path)?;
    let meta = fs::metadata(path).map_err(|_| "Файл установки недоступен")?;
    if !meta.is_file() || meta.len() > limit {
        return Err("Неверный размер файла установки".into());
    }
    let mut data = Vec::new();
    fs::File::open(path)
        .map_err(|_| "Файл установки недоступен")?
        .take(limit + 1)
        .read_to_end(&mut data)
        .map_err(|_| "Не удалось проверить файл установки")?;
    if data.len() as u64 > limit {
        return Err("Файл установки превышает лимит".into());
    }
    Ok(data)
}
fn json(path: &Path, limit: u64) -> Result<Value, String> {
    serde_json::from_slice(&read(path, limit)?)
        .map_err(|_| "Повреждены настройки установленного приложения".into())
}
fn directory(raw: &str) -> Result<PathBuf, String> {
    let p = Path::new(raw);
    if raw.is_empty()
        || raw.starts_with(['\\', '/']) && cfg!(windows)
        || raw.starts_with("//")
        || raw.starts_with("\\\\")
        || raw.chars().any(|c| c.is_control() || c == ',')
        || !p.is_absolute()
        || p.components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        || p.parent().is_none()
    {
        return Err("Нужна абсолютная локальная папка без ссылок и переходов к родителю".into());
    }
    safe(p)?;
    if !p.is_dir() {
        return Err("Папка существующей установки не найдена".into());
    }
    fs::canonicalize(p).map_err(|_| "Не удалось проверить путь установки".into())
}
fn relative(name: &str) -> bool {
    !name.is_empty()
        && !name.contains(['\\', ':'])
        && !name.chars().any(|c| c.is_control())
        && !name.split('/').any(|p| {
            p.is_empty()
                || p == "."
                || p == ".."
                || p.ends_with(['.', ' '])
                || p.chars().any(|c| "<>\"|?*".contains(c))
        })
        && Path::new(name)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}
fn digest_file(path: &Path, expected: &Entry) -> Result<(), String> {
    safe(path)?;
    let meta = fs::metadata(path).map_err(|_| "Не найден файл проверенной установки")?;
    if !meta.is_file()
        || meta.len() != expected.bytes
        || meta.len() > 64 * 1024 * 1024
        || !hex(&expected.sha256)
    {
        return Err("Изменился файл установленного приложения".into());
    }
    let mut file = fs::File::open(path).map_err(|_| "Файл приложения недоступен")?;
    let mut digest = Sha256::new();
    let mut piece = [0u8; 65536];
    let mut total = 0;
    loop {
        let n = file
            .read(&mut piece)
            .map_err(|_| "Ошибка проверки файла приложения")?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > expected.bytes {
            return Err("Файл приложения изменился при проверке".into());
        }
        digest.update(&piece[..n]);
    }
    if total != expected.bytes || format!("{:x}", digest.finalize()) != expected.sha256 {
        return Err("Контрольная сумма приложения не совпадает. Запуск отменён".into());
    }
    Ok(())
}
fn runtime_entries(
    app: &Path,
    path: &Path,
    names: &HashSet<String>,
    count: &mut usize,
) -> Result<(), String> {
    safe(path)?;
    for entry in fs::read_dir(path).map_err(|_| "Встроенный Python недоступен")?
    {
        let path = entry
            .map_err(|_| "Не удалось проверить встроенный Python")?
            .path();
        let meta =
            fs::symlink_metadata(&path).map_err(|_| "Не удалось проверить встроенный Python")?;
        *count += 1;
        if *count > 10000 || linked(&meta) {
            return Err("Небезопасный файл встроенного Python".into());
        }
        if meta.is_dir() {
            runtime_entries(app, &path, names, count)?;
        } else if !meta.is_file()
            || !names.contains(
                &path
                    .strip_prefix(app)
                    .map_err(|_| "Небезопасный путь Python")?
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_lowercase(),
            )
        {
            return Err("В каталоге Python найдены непроверенные файлы".into());
        }
    }
    Ok(())
}
fn verify(app: &Path, data: &Path, version: &str) -> Result<(), String> {
    let state=json(&data.join("update-state.json"),1024*1024).map_err(|_|"Нет записи о проверенной установке. Сначала подготовьте серверную часть официальным установщиком; внешний провайдер доступен без неё")?;
    let pinned = state
        .get("trustedManifestHashes")
        .and_then(|v| v.get(version))
        .and_then(Value::as_str)
        .filter(|v| hex(v))
        .ok_or(
            "У этой версии нет сохранённой проверки целостности; автоматический запуск отменён",
        )?;
    let raw = read(&app.join("manifest.json"), 2 * 1024 * 1024)?;
    if format!("{:x}", Sha256::digest(&raw)) != pinned {
        return Err("Manifest установленной версии изменился; запуск отменён".into());
    }
    let manifest: Manifest =
        serde_json::from_slice(&raw).map_err(|_| "Неверный manifest установки")?;
    if manifest.format != 1 || manifest.files.is_empty() || manifest.files.len() > 10000 {
        return Err("Неверный manifest установки".into());
    }
    let mut names = HashSet::new();
    let mut total = 0u64;
    for entry in &manifest.files {
        if !relative(&entry.path) || !names.insert(entry.path.to_lowercase()) {
            return Err("Небезопасный путь в manifest установки".into());
        }
        total = total
            .checked_add(entry.bytes)
            .ok_or("Превышен размер установки")?;
        if total > 384 * 1024 * 1024 {
            return Err("Превышен размер проверяемой установки".into());
        }
        digest_file(&app.join(&entry.path), entry)?;
    }
    for required in [
        "deploy.py",
        "deployment.py",
        "version",
        "runtime/python.exe",
    ] {
        if !names.contains(required) {
            return Err("В проверенном выпуске нет встроенного Python или средства запуска".into());
        }
    }
    runtime_entries(app, &app.join("runtime"), &names, &mut 0)?;
    if String::from_utf8(read(&app.join("VERSION"), 128)?)
        .map_err(|_| "Неверная версия установки")?
        .trim()
        != version
    {
        return Err("Указатель версии не совпадает с установленным приложением".into());
    }
    Ok(())
}
fn validate_profile(p: &Profile) -> Result<(), String> {
    if p.project.len() < 3
        || p.project.len() > 31
        || !p.project.as_bytes()[0].is_ascii_lowercase()
        || !p
            .project
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("Неверный идентификатор существующей установки".into());
    }
    if !["docker", "disabled"].contains(&p.backend.as_str()) || p.port < 1024 {
        return Err("Неверные параметры локальных служб".into());
    }
    if p.model.is_empty()
        || p.model.len() > 128
        || !p.model.as_bytes()[0].is_ascii_alphanumeric()
        || !p
            .model
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:/-".contains(&b))
        || p.label.len() > 480
        || p.label.chars().any(char::is_control)
    {
        return Err("Неверные параметры модели установки".into());
    }
    let url =
        reqwest::Url::parse(&p.provider).map_err(|_| "Неверный адрес провайдера установки")?;
    if !["http", "https"].contains(&url.scheme())
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || p.provider.len() > 4096
        || p.provider
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return Err("Небезопасный адрес провайдера установки".into());
    }
    if p.provider_loopback && url.host_str() != Some("host.docker.internal") {
        return Err("Неверный адрес локального ретранслятора".into());
    }
    Ok(())
}
fn load(profile_path: &Path) -> Result<Installation, String> {
    let p:Profile=serde_json::from_slice(&read(profile_path,65536).map_err(|_|"Серверная часть ещё не установлена. Настройте внешний провайдер для чата или установите локальные службы отдельно")?).map_err(|_|"Повреждён профиль серверной части")?;
    validate_profile(&p)?;
    let install = directory(&p.install_dir)?;
    let data = directory(&p.data_dir)?;
    let workspace = directory(&p.workspace)?;
    if install.starts_with(&workspace)
        || workspace.starts_with(&install)
        || data.starts_with(&workspace)
        || workspace.starts_with(&data)
        || data == install
        || data.starts_with(install.join("versions"))
    {
        return Err("Папки служб, версий и проектов пересекаются".into());
    }
    let pointer: Pointer = serde_json::from_slice(&read(&install.join("current.json"), 4096)?)
        .map_err(|_| "Неверный указатель установленной версии")?;
    if !version(&pointer.version) || pointer.path != format!("versions/{}", pointer.version) {
        return Err("Небезопасный указатель установленной версии".into());
    }
    let app = install.join(&pointer.path);
    safe(&app)?;
    verify(&app, &data, &pointer.version)?;
    let settings = json(&data.join("settings.json"), 65536)?;
    if settings.get("project").and_then(Value::as_str) != Some(p.project.as_str())
        || settings.get("provider").and_then(Value::as_str) != Some(p.provider.as_str())
        || settings.get("modelId").and_then(Value::as_str) != Some(p.model.as_str())
        || settings.get("uiPort").and_then(Value::as_u64) != Some(p.port as u64)
        || settings.get("executionBackend").and_then(Value::as_str) != Some(p.backend.as_str())
        || settings.get("browserEnabled").and_then(Value::as_bool) != Some(p.browser)
        || directory(
            settings
                .get("workspaceRoot")
                .and_then(Value::as_str)
                .unwrap_or(""),
        )? != workspace
    {
        return Err(
            "Профиль запуска расходится с настройками установки. Исправьте его в установщике"
                .into(),
        );
    }
    let python = app.join("runtime/python.exe");
    Ok(Installation {
        profile: p,
        app,
        python,
    })
}
fn arguments(p: &Profile, app: &Path) -> Vec<String> {
    let mut a = vec![
        "-I".into(),
        app.join("deploy.py").to_string_lossy().into_owned(),
        "--mode".into(),
        "start".into(),
    ];
    for (k, v) in [
        ("--install-dir", p.install_dir.as_str()),
        ("--data-dir", p.data_dir.as_str()),
        ("--workspace", p.workspace.as_str()),
        ("--provider", p.provider.as_str()),
        ("--model", p.model.as_str()),
        (
            "--model-label",
            if p.label.is_empty() {
                &p.model
            } else {
                &p.label
            },
        ),
        ("--project", p.project.as_str()),
        ("--execution-backend", p.backend.as_str()),
        (
            "--browser-enabled",
            if p.browser { "true" } else { "false" },
        ),
    ] {
        a.extend([k.into(), v.into()]);
    }
    a.extend([
        "--ui-port".into(),
        p.port.to_string(),
        "--timeout".into(),
        "150".into(),
    ]);
    if p.provider_loopback {
        a.extend(["--provider-loopback-host".into(), "true".into()]);
    }
    if p.managed_model {
        for (k, v) in [
            ("--managed-model", "true"),
            ("--managed-model-path", p.managed_model_path.as_str()),
            (
                "--managed-runtime-archive",
                p.managed_runtime_archive.as_str(),
            ),
        ] {
            a.extend([k.into(), v.into()]);
        }
    }
    a
}
fn drain(mut pipe: impl Read) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while let Ok(n) = pipe.read(&mut buf) {
        if n == 0 {
            break;
        }
        if out.len() < 65536 {
            out.extend_from_slice(&buf[..n.min(65536 - out.len())]);
        }
    }
    out
}

#[cfg(windows)]
struct ProcessTree(*mut std::ffi::c_void);
#[cfg(windows)]
impl ProcessTree {
    fn attach(child: &Child) -> Result<Self, String> {
        use std::{ffi::c_void, os::windows::io::AsRawHandle, ptr};
        #[repr(C)]
        #[derive(Default)]
        struct Basic {
            process_time: i64,
            job_time: i64,
            flags: u32,
            min_ws: usize,
            max_ws: usize,
            active: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
        }
        #[repr(C)]
        #[derive(Default)]
        struct Extended {
            basic: Basic,
            io: [u64; 6],
            process_memory: usize,
            job_memory: usize,
            peak_process: usize,
            peak_job: usize,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
            fn SetInformationJobObject(
                job: *mut c_void,
                class: u32,
                info: *const c_void,
                size: u32,
            ) -> i32;
            fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
            fn CloseHandle(handle: *mut c_void) -> i32;
        }
        unsafe {
            let job = CreateJobObjectW(ptr::null(), ptr::null());
            if job.is_null() {
                return Err("Не удалось ограничить процесс запуска".into());
            }
            let mut info = Extended::default();
            info.basic.flags = 0x2000;
            if SetInformationJobObject(
                job,
                9,
                &info as *const _ as *const c_void,
                std::mem::size_of::<Extended>() as u32,
            ) == 0
                || AssignProcessToJobObject(job, child.as_raw_handle()) == 0
            {
                CloseHandle(job);
                return Err("Не удалось ограничить дерево процессов запуска".into());
            }
            Ok(Self(job))
        }
    }
}
#[cfg(windows)]
impl Drop for ProcessTree {
    fn drop(&mut self) {
        #[link(name = "kernel32")]
        extern "system" {
            fn CloseHandle(handle: *mut std::ffi::c_void) -> i32;
        }
        unsafe {
            CloseHandle(self.0);
        }
    }
}

/// Called only by an explicit GUI action. Does not install/build/update anything.
pub fn start_existing() -> Result<String, String> {
    let installation = existing()?;
    let mut command = Command::new(&installation.python);
    command
        .args(arguments(&installation.profile, &installation.app))
        .current_dir(&installation.app)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000);
    }
    let mut child = command
        .spawn()
        .map_err(|_| "Не удалось запустить встроенное средство управления службами")?;
    #[cfg(windows)]
    let tree = match ProcessTree::attach(&child) {
        Ok(v) => v,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let stdout = child
        .stdout
        .take()
        .ok_or("Не удалось читать результат запуска")?;
    let stderr = child
        .stderr
        .take()
        .ok_or("Не удалось читать результат запуска")?;
    let output = thread::spawn(move || drain(stdout));
    let errors = thread::spawn(move || drain(stderr));
    let began = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) => (),
            Err(_) => {
                let _ = child.kill();
                return Err("Не удалось получить состояние запуска".into());
            }
        }
        if began.elapsed() > Duration::from_secs(180) {
            let _ = child.kill();
            #[cfg(windows)]
            drop(tree);
            let _ = child.wait();
            return Err("Запуск превысил 180 секунд. Проверьте Docker Desktop и состояние локальных служб перед повтором".into());
        }
        thread::sleep(Duration::from_millis(100));
    };
    #[cfg(windows)]
    drop(tree);
    // Never display raw child output: Docker errors may include local paths or settings.
    let data = output
        .join()
        .map_err(|_| "Не удалось прочитать результат запуска")?;
    let _ = errors.join();
    if !status.success() {
        return Err("Локальные службы не запустились. Проверьте Docker Desktop и наличие ранее собранных образов; зависимости автоматически не устанавливались".into());
    }
    let value: Value = serde_json::from_slice(&data)
        .map_err(|_| "Не удалось подтвердить готовность локальных служб")?;
    if value.get("started").and_then(Value::as_bool) != Some(true)
        || value.get("ready").and_then(Value::as_bool) != Some(true)
    {
        return Err("Службы запущены, но готовность провайдера ещё не подтверждена".into());
    }
    Ok("Локальные службы готовы. Atomic Agent продолжает работать в собственном окне".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paths_versions_and_flags() {
        for s in [
            "../deploy.py",
            "/deploy.py",
            "runtime\\python.exe",
            "x:stream",
            "a//b",
            "a/./b",
            "a/../b",
        ] {
            assert!(!relative(s));
        }
        assert!(relative("runtime/python.exe"));
        assert!(version("0.2.4"));
        assert!(!version("../0.2.4"));
        let p = Profile {
            install_dir: "install space".into(),
            workspace: "projects Юникод".into(),
            provider_loopback: true,
            ..Profile::default()
        };
        let a = arguments(&p, Path::new("app space"));
        let n = a.iter().position(|v| v == "--workspace").unwrap();
        assert_eq!(a[n + 1], "projects Юникод");
        assert!(a.iter().any(|v| v == "--provider-loopback-host"));
        assert!(!a.iter().any(|v| [
            "prepare",
            "build",
            "--provider-key-file",
            "--provider-loopback"
        ]
        .contains(&v.as_str())));
    }
    #[test]
    fn provider_credentials_and_unapproved_backends_are_rejected() {
        let mut p = Profile {
            project: "atomic-agent".into(),
            backend: "docker".into(),
            model: "safe-model".into(),
            provider: "http://host.docker.internal:8088/v1".into(),
            port: 8089,
            ..Profile::default()
        };
        assert!(validate_profile(&p).is_ok());
        p.provider = "https://user:password@example.invalid/v1".into();
        assert!(validate_profile(&p).is_err());
        p.provider = "https://example.invalid/v1".into();
        p.backend = "shell".into();
        assert!(validate_profile(&p).is_err());
    }
    #[test]
    fn verified_manifest_rejects_modified_and_extra_runtime_code() {
        struct Fixture(PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let temp = std::env::temp_dir();
                if self.0.parent() == Some(temp.as_path())
                    && self
                        .0
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                        .starts_with("candy-services-test-")
                {
                    let _ = fs::remove_dir_all(&self.0);
                }
            }
        }
        let fixture = Fixture(
            std::env::temp_dir().join(format!("candy-services-test-{}", uuid::Uuid::new_v4())),
        );
        let app = fixture.0.join("app");
        let data = fixture.0.join("data");
        fs::create_dir_all(app.join("runtime")).unwrap();
        fs::create_dir_all(&data).unwrap();
        let files = [
            ("deploy.py", b"# not executed".as_slice()),
            ("deployment.py", b"# not executed".as_slice()),
            ("VERSION", b"0.2.4".as_slice()),
            ("runtime/python.exe", b"not an executable".as_slice()),
        ];
        let mut entries = Vec::new();
        for (name, bytes) in files {
            fs::write(app.join(name), bytes).unwrap();
            entries.push(serde_json::json!({"path":name,"bytes":bytes.len(),"sha256":format!("{:x}",Sha256::digest(bytes))}));
        }
        let manifest = serde_json::json!({"format":1,"files":entries}).to_string();
        fs::write(app.join("manifest.json"), &manifest).unwrap();
        fs::write(data.join("update-state.json"),serde_json::json!({"trustedManifestHashes":{"0.2.4":format!("{:x}",Sha256::digest(manifest.as_bytes()))}}).to_string()).unwrap();
        assert!(verify(&app, &data, "0.2.4").is_ok());
        fs::write(app.join("deploy.py"), b"# changed").unwrap();
        assert!(verify(&app, &data, "0.2.4").is_err());
        fs::write(app.join("deploy.py"), b"# not executed").unwrap();
        fs::write(app.join("runtime/sitecustomize.py"), b"# never execute").unwrap();
        assert!(verify(&app, &data, "0.2.4").is_err());
    }
}
