//! Native Atomic Agent updater. Public release metadata; publisher-signed archive only.
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{blocking::Client, redirect::Policy, Url};
use rsa::{
    pkcs1v15::{Signature, VerifyingKey},
    signature::Verifier,
    BigUint, RsaPublicKey,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::{Cursor, Read, Write},
    path::{Component, Path, PathBuf},
    process::Command,
    time::Duration,
};
const REPO: &str = "maxwell2010/atomic-agent";
const PUBLIC_KEY: &str = include_str!("../../updates/trusted-key.xml");
const MAX_EXE: u64 = 64 * 1024 * 1024;
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Archive {
    name: String,
    sha256: String,
    bytes: u64,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Manifest {
    format: u32,
    repository: String,
    version: String,
    platform: String,
    archive: Archive,
}
#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    url: String,
}
#[derive(Deserialize, Serialize)]
struct Pointer {
    version: String,
    path: String,
    sha256: String,
}
fn version(v: &str) -> Result<(u32, u32, u32), String> {
    let parts: Vec<_> = v.split('.').collect();
    if parts.len() != 3 {
        return Err("Неверная стабильная версия".into());
    }
    let mut n = [0; 3];
    for (i, p) in parts.iter().enumerate() {
        if p.is_empty()
            || p.len() > 5
            || p.len() > 1 && p.starts_with('0')
            || !p.bytes().all(|x| x.is_ascii_digit())
        {
            return Err("Неверная стабильная версия".into());
        }
        n[i] = p.parse().map_err(|_| "Неверная версия")?;
    }
    Ok((n[0], n[1], n[2]))
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn hex(v: &str) -> bool {
    v.len() == 64
        && v.bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.username().is_empty()
        && url.password().is_none()
        && url.port_or_known_default() == Some(443)
        && [
            "api.github.com",
            "github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
        ]
        .contains(&url.host_str().unwrap_or(""))
}
#[derive(Clone, Copy)]
enum FetchKind {
    Metadata,
    Asset,
}
fn request(client: &Client, url: Url, kind: FetchKind) -> reqwest::blocking::RequestBuilder {
    client
        .get(url)
        .header("User-Agent", "AtomicAgent-Native-Updater/1")
        .header(
            "Accept",
            match kind {
                FetchKind::Metadata => "application/vnd.github+json",
                FetchKind::Asset => "application/octet-stream",
            },
        )
}
fn fetch(url: &str, limit: u64, kind: FetchKind) -> Result<Vec<u8>, String> {
    let url = Url::parse(url).map_err(|_| "Неверный URL обновления")?;
    if !allowed(&url) {
        return Err("Недоверенный адрес обновления".into());
    }
    let client = Client::builder()
        .no_proxy()
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(60))
        .redirect(Policy::custom(|a| {
            if a.previous().len() >= 5 {
                a.error("Слишком много перенаправлений")
            } else if !allowed(a.url()) {
                a.error("Недоверенное перенаправление")
            } else {
                a.follow()
            }
        }))
        .build()
        .map_err(|_| "Не удалось создать клиент обновлений")?;
    let response = request(&client, url, kind)
        .send()
        .map_err(|_| "Не удалось подключиться к GitHub")?;
    if !response.status().is_success() {
        return Err(format!("GitHub: HTTP {}. Для приватного репозитория нужен отдельный доступ; учётные данные браузера не используются.",response.status().as_u16()));
    }
    if response.content_length().is_some_and(|n| n > limit) {
        return Err("Файл обновления превышает лимит".into());
    }
    let mut bytes = Vec::new();
    response
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| "Загрузка обновления не завершена")?;
    if bytes.len() as u64 > limit {
        return Err("Файл обновления превышает лимит".into());
    }
    Ok(bytes)
}
fn xml_part<'a>(xml: &'a str, name: &str) -> Result<&'a str, String> {
    let begin = format!("<{name}>");
    let end = format!("</{name}>");
    let start = xml.find(&begin).ok_or("Неверный открытый ключ")? + begin.len();
    let finish = xml[start..].find(&end).ok_or("Неверный открытый ключ")? + start;
    Ok(&xml[start..finish])
}
fn public_key() -> Result<RsaPublicKey, String> {
    let n = STANDARD
        .decode(xml_part(PUBLIC_KEY, "Modulus")?.trim())
        .map_err(|_| "Неверный модуль RSA")?;
    let e = STANDARD
        .decode(xml_part(PUBLIC_KEY, "Exponent")?.trim())
        .map_err(|_| "Неверная экспонента RSA")?;
    RsaPublicKey::new(BigUint::from_bytes_be(&n), BigUint::from_bytes_be(&e))
        .map_err(|_| "Неверный открытый ключ".into())
}
fn verify_with(key: RsaPublicKey, raw: &[u8], signature: &[u8]) -> Result<(), String> {
    let sig = Signature::try_from(signature).map_err(|_| "Неверный формат подписи")?;
    VerifyingKey::<Sha256>::new(key)
        .verify(raw, &sig)
        .map_err(|_| "Подпись издателя не подтверждена".into())
}
fn trusted(
    version_str: &str,
    prefix: &str,
    raw: &[u8],
    signature: &[u8],
) -> Result<Manifest, String> {
    verify_with(public_key()?, raw, signature)?;
    let m: Manifest = serde_json::from_slice(raw).map_err(|_| "Неверный подписанный manifest")?;
    if m.format != 1
        || m.repository != REPO
        || m.version != version_str
        || m.platform != "windows-x64"
        || m.archive.name != format!("{prefix}.zip")
        || !hex(&m.archive.sha256)
        || m.archive.bytes == 0
        || m.archive.bytes > MAX_EXE
    {
        return Err("Подписанный manifest не соответствует Atomic Agent Windows x64".into());
    }
    version(&m.version)?;
    Ok(m)
}
fn unsafe_member(name: &str) -> bool {
    name.is_empty()
        || name.starts_with('/')
        || name.contains('\\')
        || name
            .chars()
            .any(|c| c.is_control() || ":<>\"|?*".contains(c))
        || name.split('/').any(|p| {
            p == "."
                || p == ".."
                || p.ends_with('.')
                || p.ends_with(' ')
                || [
                    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6",
                    "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7",
                    "LPT8", "LPT9",
                ]
                .contains(
                    &p.split('.')
                        .next()
                        .unwrap_or("")
                        .to_ascii_uppercase()
                        .as_str(),
                )
        })
}
fn candy_from_zip(bytes: &[u8], m: &Manifest) -> Result<Vec<u8>, String> {
    if bytes.len() as u64 != m.archive.bytes || digest(bytes) != m.archive.sha256 {
        return Err("Контрольная сумма архива не совпадает".into());
    }
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).map_err(|_| "Неверный ZIP")?;
    if archive.len() > 5000 {
        return Err("Слишком много файлов в архиве".into());
    }
    let mut names = HashSet::new();
    let mut result = None;
    for i in 0..archive.len() {
        let mut file = archive
            .by_index(i)
            .map_err(|_| "Не удалось прочитать ZIP")?;
        let name = file.name().to_owned();
        if unsafe_member(&name)
            || !names.insert(name.trim_end_matches('/').to_lowercase())
            || file
                .unix_mode()
                .is_some_and(|m| !matches!(m & 0o170000, 0 | 0o100000 | 0o040000))
        {
            return Err("Небезопасный путь/ссылка в ZIP".into());
        }
        if name != "Candy.exe" {
            continue;
        }
        if file.is_dir() || file.size() == 0 || file.size() > MAX_EXE {
            return Err("Неверный размер Candy.exe".into());
        }
        let mut exe = Vec::new();
        (&mut file)
            .take(MAX_EXE + 1)
            .read_to_end(&mut exe)
            .map_err(|_| "Ошибка целостности Candy.exe")?;
        if exe.len() as u64 > MAX_EXE || !exe.starts_with(b"MZ") {
            return Err("Неверный Candy.exe".into());
        }
        result = Some(exe);
    }
    result.ok_or_else(|| {
        "В подписанном релизе нет корневого Candy.exe; старый браузерный пакет не запускается"
            .into()
    })
}
fn safe(path: &Path) -> Result<(), String> {
    for p in path.ancestors() {
        if let Ok(m) = fs::symlink_metadata(p) {
            if m.file_type().is_symlink() {
                return Err("Ссылки в каталоге обновлений запрещены".into());
            }
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                if m.file_attributes() & 0x400 != 0 {
                    return Err("Reparse-каталоги обновлений запрещены".into());
                }
            }
        }
    }
    Ok(())
}
fn read(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    safe(path)?;
    let m = fs::metadata(path).map_err(|e| e.to_string())?;
    if !m.is_file() || m.len() > max {
        return Err("Неверный размер файла обновления".into());
    }
    let mut v = Vec::new();
    fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(max + 1)
        .read_to_end(&mut v)
        .map_err(|e| e.to_string())?;
    if v.len() as u64 > max {
        return Err("Файл слишком большой".into());
    }
    Ok(v)
}
fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    safe(path)?;
    let parent = path.parent().ok_or("Нет каталога")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let tmp = parent.join(format!(".update-{}.tmp", uuid::Uuid::new_v4()));
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)
        .map_err(|e| e.to_string())?;
    f.write_all(bytes).map_err(|e| e.to_string())?;
    f.sync_all().map_err(|e| e.to_string())?;
    drop(f);
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(tmp);
        return Err(e.to_string());
    }
    Ok(())
}
pub fn check(data: &Path) -> Result<String, String> {
    check_with_current(data, env!("CARGO_PKG_VERSION"))
}
fn check_with_current(data: &Path, current: &str) -> Result<String, String> {
    version(current)?;
    safe(data)?;
    let raw = fetch(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        1024 * 1024,
        FetchKind::Metadata,
    )?;
    let r: Release = serde_json::from_slice(&raw).map_err(|_| "Неверный ответ GitHub")?;
    if r.draft || r.prerelease {
        return Err("Допустим только опубликованный стабильный релиз".into());
    }
    let v = r.tag_name.strip_prefix('v').ok_or("Неверный тег релиза")?;
    if version(v)? <= version(current)? {
        return Ok("Atomic Agent уже обновлён".into());
    }
    // A publisher may move latest back to an older stable release. Only a fully
    // signature/archive/binary-verified local stage is a trusted high-water mark.
    if keep_prepared(
        v,
        staged_with_current(data, current).ok().flatten().as_deref(),
    )? {
        return Ok("Уже подготовлена эта или более новая проверенная версия Atomic Agent".into());
    }
    let prefix = format!("AtomicAgent-{v}-windows-x64");
    let asset = |name: &str, limit: u64| -> Result<Vec<u8>, String> {
        let a = r
            .assets
            .iter()
            .find(|x| x.name == name)
            .ok_or("В релизе нет подписанных файлов Atomic Agent")?;
        let allowed_prefix = format!("https://api.github.com/repos/{REPO}/releases/assets/");
        if a.size == 0
            || a.size > limit
            || !a
                .url
                .strip_prefix(&allowed_prefix)
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()))
        {
            return Err("Недоверенный ресурс релиза".into());
        }
        fetch(&a.url, limit, FetchKind::Asset)
    };
    let manifest = asset(&format!("{prefix}.manifest.json"), 65536)?;
    let signature = asset(&format!("{prefix}.manifest.sig"), 2048)?;
    let m = trusted(v, &prefix, &manifest, &signature)?;
    let bytes = asset(&m.archive.name, MAX_EXE)?;
    let exe = candy_from_zip(&bytes, &m)?;
    let folder = data.join("versions").join(v);
    safe(&folder)?;
    fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    write(&folder.join("archive.zip"), &bytes)?;
    write(&folder.join("manifest.json"), &manifest)?;
    write(&folder.join("manifest.sig"), &signature)?;
    write(&folder.join("Candy.exe"), &exe)?;
    let pointer = Pointer {
        version: v.into(),
        path: format!("versions/{v}/Candy.exe"),
        sha256: digest(&exe),
    };
    write(
        &data.join("native-update.json"),
        &serde_json::to_vec_pretty(&pointer).map_err(|e| e.to_string())?,
    )?;
    Ok(format!(
        "Проверена подпись и подготовлен Atomic Agent {v}. Обновление запускается при следующем старте."
    ))
}
fn keep_prepared(incoming: &str, verified_exe: Option<&Path>) -> Result<bool, String> {
    let Some(exe) = verified_exe else {
        return Ok(false);
    };
    let prepared = exe
        .parent()
        .and_then(Path::file_name)
        .and_then(|v| v.to_str())
        .ok_or("Неверный каталог проверенного обновления")?;
    Ok(version(prepared)? >= version(incoming)?)
}
fn staged(data: &Path) -> Result<Option<PathBuf>, String> {
    staged_with_current(data, env!("CARGO_PKG_VERSION"))
}
fn staged_with_current(data: &Path, current: &str) -> Result<Option<PathBuf>, String> {
    let path = data.join("native-update.json");
    if !path.exists() {
        return Ok(None);
    }
    let pointer: Pointer =
        serde_json::from_slice(&read(&path, 4096)?).map_err(|_| "Неверный указатель обновления")?;
    if version(&pointer.version)? <= version(current)? {
        return Ok(None);
    }
    if pointer.path != format!("versions/{}/Candy.exe", pointer.version)
        || !hex(&pointer.sha256)
        || Path::new(&pointer.path)
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err("Небезопасный указатель обновления".into());
    }
    let folder = data.join("versions").join(&pointer.version);
    safe(&folder)?;
    let raw = read(&folder.join("manifest.json"), 65536)?;
    let sig = read(&folder.join("manifest.sig"), 2048)?;
    let m = trusted(
        &pointer.version,
        &format!("AtomicAgent-{}-windows-x64", pointer.version),
        &raw,
        &sig,
    )?;
    for item in fs::read_dir(&folder).map_err(|e| e.to_string())? {
        let item = item.map_err(|e| e.to_string())?;
        let name = item.file_name();
        if !["archive.zip", "manifest.json", "manifest.sig", "Candy.exe"]
            .iter()
            .any(|allowed| name == std::ffi::OsStr::new(allowed))
        {
            return Err("Неожиданный файл рядом с обновлением; запуск отменён".into());
        }
    }
    let source = candy_from_zip(&read(&folder.join("archive.zip"), MAX_EXE)?, &m)?;
    let exe = folder.join("Candy.exe");
    let actual = read(&exe, MAX_EXE)?;
    if digest(&source) != pointer.sha256 || actual != source {
        return Err("Подготовленное приложение изменено; запуск отменён".into());
    }
    Ok(Some(exe))
}
pub fn dispatch(data: &Path) -> Result<bool, String> {
    if let Some(exe) = staged(data)? {
        if std::env::current_exe()
            .ok()
            .and_then(|p| p.canonicalize().ok())
            == exe.canonicalize().ok()
        {
            return Ok(false);
        }
        #[cfg(windows)]
        let _image_lock = {
            use std::os::windows::fs::OpenOptionsExt;
            let handle = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open(&exe)
                .map_err(|_| "Не удалось защитить проверенный файл от изменения")?;
            if staged(data)?.as_ref() != Some(&exe) {
                return Err("Указатель обновления изменён".into());
            }
            handle
        };
        Command::new(&exe)
            .current_dir(exe.parent().ok_or("Нет каталога приложения")?)
            .arg("--data-dir")
            .arg(
                data.canonicalize()
                    .map_err(|_| "Каталог данных не найден")?,
            )
            .spawn()
            .map_err(|e| format!("Не удалось запустить обновлённый Atomic Agent: {e}"))?;
        Ok(true)
    } else {
        Ok(false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn github_metadata_and_asset_media_are_distinct() {
        let client = Client::builder().no_proxy().build().unwrap();
        for (kind, url, accept) in [
            (
                FetchKind::Metadata,
                format!("https://api.github.com/repos/{REPO}/releases/latest"),
                "application/vnd.github+json",
            ),
            (
                FetchKind::Asset,
                format!("https://api.github.com/repos/{REPO}/releases/assets/123"),
                "application/octet-stream",
            ),
        ] {
            let built = request(&client, Url::parse(&url).unwrap(), kind)
                .build()
                .unwrap();
            assert_eq!(built.headers().get("Accept").unwrap(), accept);
            assert_eq!(
                built.headers().get("User-Agent").unwrap(),
                "AtomicAgent-Native-Updater/1"
            );
            assert!(!built.headers().contains_key("Authorization"));
        }
    }
    #[test]
    #[ignore = "Explicit trusted GitHub live staging smoke; downloads signed public release, never executes"]
    fn live_public_release_staging_without_execution() {
        let data =
            std::env::temp_dir().join(format!("candy-updater-live-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&data).unwrap();
        let result = check_with_current(&data, "0.0.0").expect("Live signed public update staging");
        let pointer: Pointer =
            serde_json::from_slice(&read(&data.join("native-update.json"), 4096).unwrap()).unwrap();
        let exe = staged_with_current(&data, "0.0.0")
            .unwrap()
            .expect("Verified staged executable");
        let folder = exe.parent().unwrap();
        let raw = read(&folder.join("manifest.json"), 65536).unwrap();
        let signature = read(&folder.join("manifest.sig"), 2048).unwrap();
        let manifest = trusted(
            &pointer.version,
            &format!("AtomicAgent-{}-windows-x64", pointer.version),
            &raw,
            &signature,
        )
        .unwrap();
        let archive = read(&folder.join("archive.zip"), MAX_EXE).unwrap();
        let extracted = candy_from_zip(&archive, &manifest).unwrap();
        assert_eq!(read(&exe, MAX_EXE).unwrap(), extracted);
        assert_eq!(pointer.sha256, digest(&extracted));
        assert_eq!(
            pointer.path,
            format!("versions/{}/Candy.exe", pointer.version)
        );
        assert!(version(&pointer.version).unwrap() > version("0.0.0").unwrap());
        println!(
            "{}",
            serde_json::json!({"live_staging":true,"version":pointer.version,"archive_bytes":archive.len(),"archive_sha256":digest(&archive),"exe_bytes":extracted.len(),"exe_sha256":pointer.sha256,"signature_verified":true,"executed":false,"message":result})
        );
        // Only this test-created RAM temporary directory is removed.
        fs::remove_dir_all(&data).unwrap();
    }
    #[test]
    fn stable_versions_no_downgrade() {
        assert!(version("0.3.1").unwrap() > version("0.3.0").unwrap());
        for x in ["../1", "01.0.0", "1.0.0-beta", "1.0", "1.0.999999"] {
            assert!(version(x).is_err());
        }
    }
    #[test]
    fn verified_prepared_version_is_high_water() {
        let staged = Path::new("versions/0.4.0/Candy.exe");
        assert!(keep_prepared("0.3.5", Some(staged)).unwrap());
        assert!(keep_prepared("0.4.0", Some(staged)).unwrap());
        assert!(!keep_prepared("0.4.1", Some(staged)).unwrap());
        assert!(!keep_prepared("0.3.5", None).unwrap());
    }
    #[test]
    fn paths_and_hosts() {
        for p in [
            "../Candy.exe",
            "/Candy.exe",
            "x\\Candy.exe",
            "Candy.exe:stream",
            "AUX.txt",
        ] {
            assert!(unsafe_member(p));
        }
        assert!(!unsafe_member("Candy.exe"));
        for u in [
            "http://github.com/x",
            "https://github.com.evil.example/x",
            "https://user:pass@github.com/x",
            "https://github.com:444/x",
        ] {
            assert!(!allowed(&Url::parse(u).unwrap()));
        }
    }
    #[test]
    fn publisher_key_and_bad_signature() {
        let key = public_key().unwrap();
        assert!(verify_with(key, b"manifest", &[0; 384]).is_err());
    }
    #[test]
    fn signatures_reject_tamper() {
        use rsa::{
            pkcs1v15::SigningKey,
            signature::{SignatureEncoding, Signer},
            RsaPrivateKey,
        };
        let secret = RsaPrivateKey::new(&mut rsa::rand_core::OsRng, 1024).unwrap();
        let key = secret.to_public_key();
        let signer = SigningKey::<Sha256>::new(secret);
        let sig = signer.sign(b"fixture").to_vec();
        assert!(verify_with(key.clone(), b"fixture", &sig).is_ok());
        assert!(verify_with(key, b"changed", &sig).is_err());
    }
    fn archive(extra: Option<&str>) -> (Vec<u8>, Manifest) {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("Candy.exe", options).unwrap();
        zip.write_all(b"MZ-synthetic-test-not-executable").unwrap();
        if let Some(name) = extra {
            zip.start_file(name, options).unwrap();
            zip.write_all(b"fixture").unwrap();
        }
        let bytes = zip.finish().unwrap().into_inner();
        let m = Manifest {
            format: 1,
            repository: REPO.into(),
            version: "0.3.1".into(),
            platform: "windows-x64".into(),
            archive: Archive {
                name: "AtomicAgent-0.3.1-windows-x64.zip".into(),
                sha256: digest(&bytes),
                bytes: bytes.len() as u64,
            },
        };
        (bytes, m)
    }
    #[test]
    fn archive_hash_and_exact_binary() {
        let (bytes, m) = archive(Some("README.md"));
        assert_eq!(
            candy_from_zip(&bytes, &m).unwrap(),
            b"MZ-synthetic-test-not-executable"
        );
        let mut changed = bytes;
        changed.push(0);
        assert!(candy_from_zip(&changed, &m).is_err());
    }
    #[test]
    fn zip_traversal_and_case_collision_rejected() {
        for name in ["../escape", "candy.EXE"] {
            let (bytes, m) = archive(Some(name));
            assert!(candy_from_zip(&bytes, &m).is_err());
        }
    }
    #[test]
    fn staged_pointer_cannot_escape_or_downgrade() {
        let data =
            std::env::temp_dir().join(format!("candy-updater-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&data).unwrap();
        let future = format!("{}.0.0", version(env!("CARGO_PKG_VERSION")).unwrap().0 + 1);
        let mut pointer = Pointer {
            version: future,
            path: "../Candy.exe".into(),
            sha256: "0".repeat(64),
        };
        write(
            &data.join("native-update.json"),
            &serde_json::to_vec(&pointer).unwrap(),
        )
        .unwrap();
        assert!(staged(&data).is_err());
        pointer.version = "0.0.0".into();
        write(
            &data.join("native-update.json"),
            &serde_json::to_vec(&pointer).unwrap(),
        )
        .unwrap();
        assert!(staged(&data).unwrap().is_none());
        fs::remove_dir_all(data).unwrap();
    }
}
