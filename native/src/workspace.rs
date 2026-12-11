//! Scoped project files. File contents and .git metadata are data, never commands.
use serde_json::{json, Value};
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use uuid::Uuid;

const MAX_BYTES: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 500;
const TRASH: &str = ".candy-trash";

fn failure(_: impl std::fmt::Display) -> String {
    "Не удалось выполнить файловую операцию".into()
}

fn valid_name(name: &str) -> bool {
    if name.is_empty()
        || matches!(name, "." | "..")
        || name.ends_with([' ', '.'])
        || name
            .chars()
            .any(|c| c.is_control() || "\\/:<>\"|?*".contains(c))
        || name.eq_ignore_ascii_case(TRASH)
        || name.eq_ignore_ascii_case(".atomic-trash")
        || name.to_ascii_lowercase().starts_with(".candy-write-")
    {
        return false;
    }
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) {
        return false;
    }
    if let Some(number) = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
    {
        if matches!(
            number,
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
        ) {
            return false;
        }
    }
    true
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

fn check_chain(path: &Path) -> Result<(), String> {
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) if linked(&meta) => {
                return Err("Ссылки и reparse points в рабочей папке запрещены".into())
            }
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => return Err(failure(error)),
        }
    }
    Ok(())
}

fn root_path(root: &str) -> Result<PathBuf, String> {
    let path = PathBuf::from(root);
    if root.is_empty()
        || root.len() > 2048
        || !path.is_absolute()
        || path.parent().is_none()
        || root.starts_with(['\\'])
        || root.starts_with("//")
        || root.chars().any(char::is_control)
    {
        return Err("Нужен абсолютный локальный путь рабочей папки".into());
    }
    for (index, component) in root
        .split(['/', '\\'])
        .filter(|p| !p.is_empty())
        .enumerate()
    {
        if cfg!(windows)
            && index == 0
            && component.len() == 2
            && component.as_bytes()[1] == b':'
            && component.as_bytes()[0].is_ascii_alphabetic()
        {
            continue;
        }
        if !valid_name(component) {
            return Err("Некорректный путь рабочей папки".into());
        }
    }
    if path
        .components()
        .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("Переходы по каталогам запрещены".into());
    }
    check_chain(&path)?;
    Ok(path)
}

pub fn ensure_root(root: &str) -> Result<(), String> {
    let path = root_path(root)?;
    let mut ancestors: Vec<&Path> = path.ancestors().collect();
    ancestors.reverse();
    for directory in ancestors {
        check_chain(directory)?;
        match fs::symlink_metadata(directory) {
            Ok(meta) if meta.is_dir() && !linked(&meta) => (),
            Ok(_) => return Err("Рабочий путь должен быть каталогом".into()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                check_chain(directory)?;
                fs::create_dir(directory).map_err(failure)?;
            }
            Err(error) => return Err(failure(error)),
        }
    }
    check_chain(&path)
}

fn scope(root: &str) -> Result<PathBuf, String> {
    let path = root_path(root)?;
    if !path.is_dir() {
        return Err("Рабочая папка не существует".into());
    }
    fs::canonicalize(path).map_err(failure)
}

fn resolve(root: &Path, relative: &str, allow_root: bool) -> Result<PathBuf, String> {
    if allow_root && matches!(relative, "" | ".") {
        check_chain(root)?;
        return Ok(root.to_owned());
    }
    if relative.is_empty() || relative.len() > 1024 || relative.split('/').any(|p| !valid_name(p)) {
        return Err("Нужен относительный путь внутри рабочей папки".into());
    }
    let target = root.join(relative);
    check_chain(&target)?;
    let parent = target.parent().ok_or("Некорректный путь")?;
    let canonical = fs::canonicalize(parent).map_err(failure)?;
    if !canonical.starts_with(root) {
        return Err("Выход из рабочей папки запрещён".into());
    }
    if target.exists()
        && !fs::canonicalize(&target)
            .map_err(failure)?
            .starts_with(root)
    {
        return Err("Выход из рабочей папки запрещён".into());
    }
    Ok(target)
}

fn regular(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path).map_err(failure)?;
    if !meta.is_file() || linked(&meta) {
        return Err("Нужен обычный файл без ссылок".into());
    }
    // A hard-linked file may be another name for a file outside this workspace.
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err("Жёсткие ссылки запрещены".into());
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
        struct Information {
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
            fn GetFileInformationByHandle(file: *mut c_void, information: *mut Information) -> i32;
        }
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(0x0020_0000)
            .open(path)
            .map_err(failure)?;
        let mut information = Information::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0
            || information.links != 1
            || information.attributes & 0x400 != 0
        {
            return Err("Нужен обычный файл без жёстких ссылок".into());
        }
    }
    Ok(meta)
}

fn read_file(path: &Path) -> Result<String, String> {
    let meta = regular(path)?;
    if meta.len() > MAX_BYTES as u64 {
        return Err("Файл превышает лимит 1 МиБ".into());
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0020_0000);
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x20000 | 0x800);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(0x100 | 0x4);
    }
    let file = options.open(path).map_err(failure)?;
    let opened = file.metadata().map_err(failure)?;
    if linked(&opened) || !opened.is_file() {
        return Err("Нужен обычный файл без ссылок".into());
    }
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(failure)?;
    if bytes.len() > MAX_BYTES {
        return Err("Файл превышает лимит 1 МиБ".into());
    }
    String::from_utf8(bytes).map_err(|_| "Для чтения нужен текст UTF-8".into())
}

#[cfg(windows)]
fn replace(source: &Path, destination: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(existing: *const u16, new: *const u16, flags: u32) -> i32;
    }
    let source: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
    let destination: Vec<u16> = destination
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    if unsafe { MoveFileExW(source.as_ptr(), destination.as_ptr(), 1 | 8) } == 0 {
        return Err(failure(std::io::Error::last_os_error()));
    }
    Ok(())
}
#[cfg(not(windows))]
fn replace(source: &Path, destination: &Path) -> Result<(), String> {
    fs::rename(source, destination).map_err(failure)
}

fn write_atomic(root: &Path, relative: &str, content: &str) -> Result<(), String> {
    write_atomic_using(root, relative, content, replace)
}

fn write_atomic_using(
    root: &Path,
    relative: &str,
    content: &str,
    publish: impl FnOnce(&Path, &Path) -> Result<(), String>,
) -> Result<(), String> {
    if content.len() > MAX_BYTES {
        return Err("Запись превышает лимит 1 МиБ".into());
    }
    let target = resolve(root, relative, false)?;
    if target.exists() {
        regular(&target)?;
    }
    let parent = target.parent().ok_or("Некорректный путь")?;
    let temporary = parent.join(format!(".candy-write-{}", Uuid::new_v4()));
    check_chain(parent)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(failure)?;
    let result = (|| {
        file.write_all(content.as_bytes()).map_err(failure)?;
        file.sync_all().map_err(failure)?;
        drop(file);
        resolve(root, relative, false)?;
        if target.exists() {
            regular(&target)?;
        }
        publish(&temporary, &target)
    })();
    // Only the exact CreateNew temporary file owned by this operation is removed.
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn projects(root: &str) -> Result<Vec<String>, String> {
    let root = scope(root)?;
    let mut projects = Vec::new();
    for entry in fs::read_dir(&root).map_err(failure)?.take(MAX_ENTRIES + 1) {
        let entry = entry.map_err(failure)?;
        let meta = fs::symlink_metadata(entry.path()).map_err(failure)?;
        if let Some(name) = entry.file_name().to_str() {
            if valid_name(name) && meta.is_dir() && !linked(&meta) {
                projects.push(name.to_owned());
            }
        }
        if projects.len() == MAX_ENTRIES {
            break;
        }
    }
    projects.sort();
    Ok(projects)
}

fn verify_write(path: &Path, expected: &str) -> Result<(), String> {
    if read_file(path)? != expected {
        return Err("Запись могла произойти, но проверка содержимого не пройдена".into());
    }
    Ok(())
}

/// A separate, durable project recycle bin. The original name is retained on
/// disk, so recovery does not depend on saving the chat profile successfully.
pub fn project_available(root: &str, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("Нужно название проекта без пути".into());
    }
    let root = scope(root)?;
    verify_directory(&resolve(&root, name, false)?)
}
/// Metadata-only validation for a user-visible local file reference.
pub fn file_reference(root: &str, relative: &str) -> Result<bool, String> {
    let root = scope(root)?;
    let path = resolve(&root, relative, false)?;
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(failure(e)),
        Ok(_) => regular(&path).map(|_| true),
    }
}
/// Fresh canonical path for explicit native selection. Never execute this file.
pub fn file_reference_path(root: &str, relative: &str) -> Result<PathBuf, String> {
    let root = scope(root)?;
    let path = resolve(&root, relative, false)?;
    regular(&path)?;
    let canonical = fs::canonicalize(&path).map_err(failure)?;
    if !canonical.starts_with(&root) {
        return Err("Выход из рабочей папки запрещён".into());
    }
    check_chain(&canonical)?;
    regular(&canonical)?;
    Ok(canonical)
}

pub fn trash_project(root: &str, name: &str) -> Result<(), String> {
    if !valid_name(name) {
        return Err("Нужно название проекта без пути".into());
    }
    let root = scope(root)?;
    let source = resolve(&root, name, false)?;
    verify_directory(&source)?;
    let bin = root.join(TRASH).join("projects");
    check_chain(&bin)?;
    fs::create_dir_all(&bin).map_err(failure)?;
    check_chain(&bin)?;
    let slot = bin.join(Uuid::new_v4().to_string());
    fs::create_dir(&slot).map_err(failure)?;
    // Keep the on-disk spelling when Windows resolves a differently-cased input.
    let actual = fs::canonicalize(&source).map_err(failure)?;
    let actual_name = actual
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Некорректное название проекта")?;
    let target = slot.join(actual_name);
    let before = fs::symlink_metadata(&source).map_err(failure)?;
    check_chain(&source)?;
    check_chain(&target)?;
    fs::rename(&source, &target).map_err(failure)?;
    verify_recovery(&source, &target, &before)
}

pub fn trashed_projects(root: &str) -> Result<Vec<(String, String)>, String> {
    let root = scope(root)?;
    let bin = root.join(TRASH).join("projects");
    check_chain(&bin)?;
    if !bin.exists() {
        return Ok(vec![]);
    }
    let mut result = Vec::new();
    for (index, entry) in fs::read_dir(&bin)
        .map_err(failure)?
        .take(MAX_ENTRIES + 1)
        .enumerate()
    {
        if index == MAX_ENTRIES {
            return Err("В корзине больше 500 записей. Список неполный; файлы сохранены в .candy-trash/projects рабочей папки".into());
        }
        let entry = entry.map_err(failure)?;
        let id = entry.file_name().to_string_lossy().into_owned();
        if Uuid::parse_str(&id).is_err() || !entry.file_type().map_err(failure)?.is_dir() {
            continue;
        }
        check_chain(&entry.path())?;
        for (index, project) in fs::read_dir(entry.path())
            .map_err(failure)?
            .take(MAX_ENTRIES + 1)
            .enumerate()
        {
            if index == MAX_ENTRIES {
                return Err(
                    "Слишком много папок в записи корзины; данные сохранены на диске".into(),
                );
            }
            let project = project.map_err(failure)?;
            let name = project.file_name().to_string_lossy().into_owned();
            if valid_name(&name) && project.file_type().map_err(failure)?.is_dir() {
                check_chain(&project.path())?;
                result.push((id.clone(), name));
            }
        }
    }
    result.sort();
    Ok(result)
}

pub fn restore_project(root: &str, id: &str, name: &str) -> Result<(), String> {
    if Uuid::parse_str(id).is_err() || !valid_name(name) {
        return Err("Некорректная запись корзины проектов".into());
    }
    let root = scope(root)?;
    let source = root.join(TRASH).join("projects").join(id).join(name);
    check_chain(&source)?;
    verify_directory(&source)?;
    let target = resolve(&root, name, false)?;
    if target.exists() {
        return Err("Папка с таким названием уже существует. Она не изменена".into());
    }
    let before = fs::symlink_metadata(&source).map_err(failure)?;
    fs::rename(&source, &target).map_err(failure)?;
    verify_recovery(&source, &target, &before)?;
    // Only the now-empty UUID slot is removed; never recurse or purge data.
    let _ = fs::remove_dir(source.parent().ok_or("Некорректная запись корзины")?);
    Ok(())
}

const PURGE_MAX_NODES: usize = 100_000;
const PURGE_MAX_DEPTH: usize = 64;

struct PurgeEntry {
    path: PathBuf,
    before: fs::Metadata,
}

fn purge_metadata(path: &Path, base: &Path) -> Result<fs::Metadata, String> {
    if !path.starts_with(base) {
        return Err("Путь очистки вне подтверждённой корзины".into());
    }
    check_chain(path)?;
    let meta = fs::symlink_metadata(path).map_err(failure)?;
    if linked(&meta) || !(meta.is_dir() || meta.is_file()) {
        return Err(
            "Очистка отменена: ссылки, reparse points и специальные файлы запрещены".into(),
        );
    }
    if meta.is_file() {
        regular(path)?;
    }
    if !fs::canonicalize(path).map_err(failure)?.starts_with(base) {
        return Err("Путь очистки вне подтверждённой корзины".into());
    }
    Ok(meta)
}

fn purge_plan(
    path: &Path,
    base: &Path,
    depth: usize,
    remaining: &mut usize,
    plan: &mut Vec<PurgeEntry>,
) -> Result<(), String> {
    if depth > PURGE_MAX_DEPTH || *remaining == 0 {
        return Err(
            "Очистка отменена до удаления: превышен предел 100000 записей или глубина 64".into(),
        );
    }
    *remaining -= 1;
    let before = purge_metadata(path, base)?;
    if before.is_dir() {
        for child in fs::read_dir(path).map_err(failure)? {
            let child = child.map_err(failure)?;
            purge_plan(&child.path(), base, depth + 1, remaining, plan)?;
        }
    }
    plan.push(PurgeEntry {
        path: path.to_owned(),
        before,
    });
    Ok(())
}

fn purge_unchanged(before: &fs::Metadata, now: &fs::Metadata, contents: bool) -> bool {
    if before.is_dir() != now.is_dir() || before.is_file() != now.is_file() || linked(now) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if before.dev() != now.dev() || before.ino() != now.ino() {
            return false;
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if before.creation_time() != now.creation_time()
            || before.file_attributes() != now.file_attributes()
        {
            return false;
        }
    }
    !contents || (before.len() == now.len() && before.modified().ok() == now.modified().ok())
}

/// Permanently remove only the explicitly confirmed project-trash snapshot.
/// Preflight is all-or-nothing; deletion itself is not a filesystem transaction.
pub fn purge_trashed_projects(root: &str, expected: &[(String, String)]) -> Result<usize, String> {
    let configured_root = root.to_owned();
    let mut confirmed = expected.to_vec();
    confirmed.sort();
    if confirmed
        .iter()
        .any(|(id, name)| Uuid::parse_str(id).is_err() || !valid_name(name))
        || confirmed.windows(2).any(|p| p[0] == p[1])
    {
        return Err("Некорректный подтверждённый список корзины проектов".into());
    }
    if trashed_projects(root)? != confirmed {
        return Err(
            "Корзина проектов изменилась. Откройте подтверждение очистки заново; ничего не удалено"
                .into(),
        );
    }
    if confirmed.is_empty() {
        return Ok(0);
    }
    let root = scope(root)?;
    let bin = root.join(TRASH).join("projects");
    verify_directory(&bin)?;
    let mut plans = Vec::new();
    let mut remaining = PURGE_MAX_NODES;
    for (id, name) in &confirmed {
        let target = bin.join(id).join(name);
        let mut plan = Vec::new();
        purge_plan(&target, &bin, 0, &mut remaining, &mut plan)?;
        plans.push(plan);
    }
    // Detect changes during the full preflight before removing even the first file.
    if trashed_projects(&configured_root)? != confirmed {
        return Err("Корзина проектов изменилась во время проверки; ничего не удалено".into());
    }
    for entry in plans.iter().flatten() {
        let now = purge_metadata(&entry.path, &bin)?;
        if !purge_unchanged(&entry.before, &now, true) {
            return Err(
                "Содержимое корзины изменилось во время проверки; ничего не удалено".into(),
            );
        }
    }
    let mut completed = 0;
    let deletion = (|| -> Result<(), String> {
        for plan in &plans {
            for entry in plan {
                let now = purge_metadata(&entry.path, &bin)?;
                if !purge_unchanged(&entry.before, &now, now.is_file()) {
                    return Err("Содержимое корзины изменилось после проверки".into());
                }
                if now.is_dir() {
                    fs::remove_dir(&entry.path).map_err(failure)?;
                } else {
                    fs::remove_file(&entry.path).map_err(failure)?;
                }
                match fs::symlink_metadata(&entry.path) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    _ => return Err("Отсутствие удалённого пути не подтверждено".into()),
                }
            }
            completed += 1;
        }
        // Only empty slots belonging to confirmed entries; never recurse into slots.
        let slots: std::collections::BTreeSet<_> = confirmed.iter().map(|(id, _)| id).collect();
        for id in slots {
            let slot = bin.join(id);
            check_chain(&slot)?;
            if fs::read_dir(&slot).map_err(failure)?.next().is_none() {
                fs::remove_dir(&slot).map_err(failure)?;
            }
        }
        for (id, name) in &confirmed {
            match fs::symlink_metadata(bin.join(id).join(name)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => return Err("Отсутствие удалённого проекта не подтверждено".into()),
            }
        }
        Ok(())
    })();
    deletion.map_err(|error| format!("Очистка остановлена: {error}. Полностью удалено проектов: {completed}. Возможно частичное удаление; проверьте корзину перед повтором"))?;
    Ok(completed)
}
fn verify_directory(path: &Path) -> Result<(), String> {
    check_chain(path)?;
    let m = fs::symlink_metadata(path).map_err(failure)?;
    if !m.is_dir() || linked(&m) {
        return Err("Создание папки не подтверждено проверкой".into());
    }
    let _ = fs::read_dir(path).map_err(failure)?;
    Ok(())
}
fn verify_recovery(source: &Path, target: &Path, before: &fs::Metadata) -> Result<(), String> {
    match fs::symlink_metadata(source) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => {
            return Err(
                "Перемещение могло произойти, но отсутствие исходного пути не подтверждено".into(),
            )
        }
    }
    check_chain(target)?;
    let recovered = fs::symlink_metadata(target).map_err(failure)?;
    if linked(&recovered)
        || before.is_dir() != recovered.is_dir()
        || before.is_file() != recovered.is_file()
        || before.len() != recovered.len()
        || before.modified().ok() != recovered.modified().ok()
    {
        return Err("Проверка восстановимой копии в корзине не пройдена".into());
    }
    Ok(())
}
pub fn tool(root: &str, args: &Value) -> Result<Value, String> {
    let object = args.as_object().ok_or("Нужен объект аргументов")?;
    let action = object
        .get("action")
        .and_then(Value::as_str)
        .ok_or("Не указано действие")?;
    let relative = object.get("path").and_then(Value::as_str).unwrap_or(".");
    let root = scope(root)?;
    let path = resolve(&root, relative, action == "list")?;
    match action {
        "list" => {
            let meta = fs::symlink_metadata(&path).map_err(failure)?;
            if !meta.is_dir() || linked(&meta) {
                return Err("Нужен каталог".into());
            }
            let mut entries = Vec::new();
            let mut truncated = false;
            for (index, entry) in fs::read_dir(&path)
                .map_err(failure)?
                .take(MAX_ENTRIES + 1)
                .enumerate()
            {
                let entry = entry.map_err(failure)?;
                if index >= MAX_ENTRIES {
                    truncated = true;
                    break;
                }
                let name = match entry.file_name().to_str() {
                    Some(n) if valid_name(n) => n.to_owned(),
                    _ => continue,
                };
                let meta = fs::symlink_metadata(entry.path()).map_err(failure)?;
                if linked(&meta) || !(meta.is_dir() || meta.is_file()) {
                    continue;
                }
                let rel = if matches!(relative, "" | ".") {
                    name.clone()
                } else {
                    format!("{relative}/{name}")
                };
                entries.push(json!({"name":name,"path":rel,"kind":if meta.is_dir(){"directory"}else{"file"},"size":meta.len()}));
            }
            entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
            Ok(json!({"path":relative,"entries":entries,"truncated":truncated}))
        }
        "read" => Ok(json!({"path":relative,"content":read_file(&path)?})),
        "write" => {
            let content = object
                .get("content")
                .and_then(Value::as_str)
                .ok_or("Нужен текст для записи")?;
            write_atomic(&root, relative, content)?;
            verify_write(&path, content).map_err(|e| {
                format!("Изменение могло произойти, но проверка не пройдена: {}", e)
            })?;
            Ok(
                json!({"action":action,"path":relative,"applied":true,"verified":true,"verification":"exact content read after write"}),
            )
        }
        "mkdir" => {
            resolve(&root, relative, false)?;
            fs::create_dir(&path).map_err(failure)?;
            verify_directory(&path).map_err(|e| {
                format!("Изменение могло произойти, но проверка не пройдена: {}", e)
            })?;
            Ok(
                json!({"action":action,"path":relative,"applied":true,"verified":true,"verification":"directory metadata and readable listing"}),
            )
        }
        "delete" => {
            let meta = fs::symlink_metadata(&path).map_err(failure)?;
            if linked(&meta) || !(meta.is_dir() || meta.is_file()) {
                return Err("Удалять можно только обычные файлы и каталоги".into());
            }
            let trash = root.join(TRASH);
            check_chain(&trash)?;
            if !trash.exists() {
                fs::create_dir(&trash).map_err(failure)?;
            }
            if !fs::symlink_metadata(&trash).map_err(failure)?.is_dir() {
                return Err("Папка восстановления недоступна".into());
            }
            let id = Uuid::new_v4().to_string();
            let target = trash.join(&id);
            resolve(&root, relative, false)?;
            check_chain(&trash)?;
            fs::rename(&path, &target).map_err(failure)?;
            verify_recovery(&path, &target, &meta).map_err(|e| {
                format!("Изменение могло произойти, но проверка не пройдена: {}", e)
            })?;
            Ok(
                json!({"action":action,"path":relative,"applied":true,"verified":true,"trash_id":id,"verification":"source absent; recovery target metadata checked"}),
            )
        }
        _ => Err("Неизвестное файловое действие".into()),
    }
}
/// Fresh read-only completion check; no historical mutation result is reused as proof.
pub fn verify_final(
    root: &str,
    relative: &str,
    action: &str,
    content: Option<&str>,
    trash_id: Option<&str>,
) -> Result<(), String> {
    let root = scope(root)?;
    let path = resolve(&root, relative, false)?;
    match action {
        "write" => verify_write(
            &path,
            content.ok_or("Нет проверенного содержимого для итоговой сверки")?,
        ),
        "delete" => {
            match fs::symlink_metadata(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                _ => {
                    return Err(
                        "Удалённый путь снова существует или отсутствие не подтверждено".into(),
                    )
                }
            }
            let id = trash_id.ok_or("Не подтверждена восстанавливаемая копия")?;
            Uuid::parse_str(id).map_err(|_| "Неверная запись восстановления")?;
            let recovered = root.join(TRASH).join(id);
            check_chain(&recovered)?;
            let meta = fs::symlink_metadata(recovered).map_err(failure)?;
            if linked(&meta) || (!meta.is_file() && !meta.is_dir()) {
                return Err("Восстанавливаемая копия недоступна".into());
            }
            Ok(())
        }
        _ => Err("Неизвестная итоговая проверка".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmed_purge_only_removes_snapshot_project_trees_and_is_repeat_safe() {
        let f = Fixture::new();
        for name in ["one", "two", "live"] {
            fs::create_dir_all(f.0.join(name).join("nested")).unwrap();
            fs::write(f.0.join(name).join("nested/keep.txt"), name).unwrap();
        }
        trash_project(f.root(), "one").unwrap();
        trash_project(f.root(), "two").unwrap();
        fs::write(f.0.join(TRASH).join("generic-file-trash"), b"recover me").unwrap();
        fs::write(f.0.join("backup.json"), b"backup stays").unwrap();
        let empty_slot =
            f.0.join(TRASH)
                .join("projects")
                .join(Uuid::new_v4().to_string());
        fs::create_dir(&empty_slot).unwrap();
        let expected = trashed_projects(f.root()).unwrap();
        assert_eq!(expected.len(), 2);
        let mut reversed = expected.clone();
        reversed.reverse();
        assert_eq!(purge_trashed_projects(f.root(), &reversed).unwrap(), 2);
        assert!(trashed_projects(f.root()).unwrap().is_empty());
        assert!(empty_slot.is_dir());
        for (id, name) in &expected {
            assert!(!f
                .0
                .join(TRASH)
                .join("projects")
                .join(id)
                .join(name)
                .exists());
        }
        assert_eq!(fs::read(f.0.join("live/nested/keep.txt")).unwrap(), b"live");
        assert_eq!(
            fs::read(f.0.join(TRASH).join("generic-file-trash")).unwrap(),
            b"recover me"
        );
        assert_eq!(fs::read(f.0.join("backup.json")).unwrap(), b"backup stays");
        assert!(purge_trashed_projects(f.root(), &expected).is_err());
        assert_eq!(purge_trashed_projects(f.root(), &[]).unwrap(), 0);
    }
    #[test]
    fn purge_refuses_changed_or_invalid_snapshot_before_deleting_anything() {
        let f = Fixture::new();
        for name in ["one", "two"] {
            fs::create_dir(f.0.join(name)).unwrap();
            fs::write(f.0.join(name).join("keep"), name).unwrap();
        }
        trash_project(f.root(), "one").unwrap();
        let old = trashed_projects(f.root()).unwrap();
        trash_project(f.root(), "two").unwrap();
        assert!(purge_trashed_projects(f.root(), &old)
            .unwrap_err()
            .contains("изменилась"));
        let current = trashed_projects(f.root()).unwrap();
        let mut duplicate = current.clone();
        duplicate.push(current[0].clone());
        assert!(purge_trashed_projects(f.root(), &duplicate).is_err());
        for invalid in [
            ("../outside".to_string(), "one".to_string()),
            (Uuid::new_v4().to_string(), "../outside".to_string()),
        ] {
            assert!(purge_trashed_projects(f.root(), &[invalid]).is_err());
        }
        for (id, name) in &current {
            assert_eq!(
                fs::read(
                    f.0.join(TRASH)
                        .join("projects")
                        .join(id)
                        .join(name)
                        .join("keep")
                )
                .unwrap(),
                name.as_bytes()
            );
        }
    }
    #[cfg(unix)]
    #[test]
    fn purge_preflights_every_project_and_preserves_links_and_outside_files() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("private"), b"outside stays").unwrap();
        for name in ["one", "two"] {
            fs::create_dir(f.0.join(name)).unwrap();
            fs::write(f.0.join(name).join("keep"), b"inside stays").unwrap();
            trash_project(f.root(), name).unwrap();
        }
        let expected = trashed_projects(f.root()).unwrap();
        let (id, name) = expected.last().unwrap();
        let target = f.0.join(TRASH).join("projects").join(id).join(name);
        symlink(&outside.0, target.join("external")).unwrap();
        assert!(purge_trashed_projects(f.root(), &expected).is_err());
        for (id, name) in &expected {
            assert_eq!(
                fs::read(
                    f.0.join(TRASH)
                        .join("projects")
                        .join(id)
                        .join(name)
                        .join("keep")
                )
                .unwrap(),
                b"inside stays"
            );
        }
        assert!(fs::symlink_metadata(target.join("external"))
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(
            fs::read(outside.0.join("private")).unwrap(),
            b"outside stays"
        );
        fs::remove_file(target.join("external")).unwrap();
        fs::hard_link(outside.0.join("private"), target.join("linked-file")).unwrap();
        assert!(purge_trashed_projects(f.root(), &expected).is_err());
        assert_eq!(
            fs::read(outside.0.join("private")).unwrap(),
            b"outside stays"
        );
    }
    #[test]
    fn purge_depth_and_shared_node_budget_reject_before_removal() {
        let f = Fixture::new();
        fs::create_dir(f.0.join("deep")).unwrap();
        fs::write(f.0.join("deep/keep"), b"keep").unwrap();
        let mut path = f.0.join("deep");
        for _ in 0..=PURGE_MAX_DEPTH {
            path = path.join("d");
            fs::create_dir(&path).unwrap();
        }
        trash_project(f.root(), "deep").unwrap();
        let expected = trashed_projects(f.root()).unwrap();
        assert!(purge_trashed_projects(f.root(), &expected)
            .unwrap_err()
            .contains("64"));
        let (id, name) = &expected[0];
        let target = f.0.join(TRASH).join("projects").join(id).join(name);
        assert_eq!(fs::read(target.join("keep")).unwrap(), b"keep");
        let mut budget = 1;
        let mut plan = Vec::new();
        assert!(purge_plan(
            &target,
            &f.0.join(TRASH).join("projects"),
            0,
            &mut budget,
            &mut plan
        )
        .is_err());
        assert!(target.is_dir());
    }
    #[cfg(windows)]
    #[test]
    fn project_trash_preserves_actual_spelling_on_windows() {
        let f = Fixture::new();
        fs::create_dir(f.0.join("MixedCase")).unwrap();
        assert!(project_available(f.root(), "MIXEDCASE").is_ok());
        trash_project(f.root(), "MIXEDCASE").unwrap();
        let entries = trashed_projects(f.root()).unwrap();
        assert_eq!(entries[0].1, "MixedCase");
        restore_project(f.root(), &entries[0].0, &entries[0].1).unwrap();
        assert_eq!(projects(f.root()).unwrap(), vec!["MixedCase"]);
    }
    #[test]
    fn project_lookup_is_direct_and_large_trash_never_claims_empty() {
        let f = Fixture::new();
        for index in 0..501 {
            fs::write(f.0.join(format!("file-{index}")), b"keep").unwrap();
        }
        fs::create_dir(f.0.join("project")).unwrap();
        assert!(project_available(f.root(), "project").is_ok());
        let bin = f.0.join(TRASH).join("projects");
        fs::create_dir_all(&bin).unwrap();
        for _ in 0..501 {
            fs::create_dir(bin.join(Uuid::new_v4().to_string())).unwrap();
        }
        assert!(trashed_projects(f.root()).unwrap_err().contains("500"));
    }
    #[test]
    fn project_trash_survives_reload_restores_nested_files_and_rejects_collision() {
        let f = Fixture::new();
        fs::create_dir_all(f.0.join("project/nested")).unwrap();
        fs::write(f.0.join("project/nested/source.py"), b"original bytes").unwrap();
        fs::create_dir(f.0.join("other")).unwrap();
        trash_project(f.root(), "project").unwrap();
        assert_eq!(projects(f.root()).unwrap(), vec!["other"]);
        let entries = trashed_projects(f.root()).unwrap();
        assert_eq!(entries.len(), 1);
        let (id, name) = &entries[0];
        assert_eq!(name, "project");
        fs::create_dir(f.0.join("project")).unwrap();
        fs::write(f.0.join("project/keep.txt"), b"existing project").unwrap();
        assert!(restore_project(f.root(), id, name).is_err());
        assert_eq!(
            fs::read(f.0.join("project/keep.txt")).unwrap(),
            b"existing project"
        );
        fs::remove_file(f.0.join("project/keep.txt")).unwrap();
        fs::remove_dir(f.0.join("project")).unwrap();
        restore_project(f.root(), id, name).unwrap();
        assert_eq!(
            fs::read(f.0.join("project/nested/source.py")).unwrap(),
            b"original bytes"
        );
        assert!(trashed_projects(f.root()).unwrap().is_empty());
        assert!(restore_project(f.root(), id, name).is_err());
    }
    #[test]
    fn project_trash_rejects_root_traversal_and_files() {
        let f = Fixture::new();
        fs::write(f.0.join("file.txt"), b"keep").unwrap();
        for bad in [".", "..", "../outside", "a/b", ".candy-trash", "file.txt"] {
            assert!(trash_project(f.root(), bad).is_err(), "{bad}");
        }
        assert!(restore_project(f.root(), "../escape", "project").is_err());
        assert!(restore_project(f.root(), &Uuid::new_v4().to_string(), "../escape").is_err());
        assert_eq!(fs::read(f.0.join("file.txt")).unwrap(), b"keep");
    }
    #[cfg(unix)]
    #[test]
    fn project_trash_rejects_linked_source_and_bin() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        fs::create_dir(f.0.join("real")).unwrap();
        fs::write(f.0.join("real/keep.txt"), b"keep").unwrap();
        symlink(f.0.join("real"), f.0.join("alias")).unwrap();
        assert!(trash_project(f.root(), "alias").is_err());
        symlink(f.0.join("real"), f.0.join(TRASH)).unwrap();
        assert!(trash_project(f.root(), "real").is_err());
        assert!(trashed_projects(f.root()).is_err());
        assert_eq!(fs::read(f.0.join("real/keep.txt")).unwrap(), b"keep");
    }
    #[test]
    fn postconditions_detect_incorrect_content_and_missing_recovery() {
        let f = Fixture::new();
        let path = f.0.join("fixture.txt");
        fs::write(&path, b"actual").unwrap();
        assert!(verify_write(&path, "expected").is_err());
        assert!(verify_directory(&path).is_err());
        let before = fs::metadata(&path).unwrap();
        assert!(verify_recovery(&path, &f.0.join("absent"), &before).is_err());
        let written = tool(
            f.root(),
            &json!({"action":"write","path":"fixture.txt","content":"verified"}),
        )
        .unwrap();
        assert_eq!(written["verified"], true);
        let deleted = tool(f.root(), &json!({"action":"delete","path":"fixture.txt"})).unwrap();
        assert_eq!(deleted["verified"], true);
        assert!(!path.exists());
        assert_eq!(
            fs::read(f.0.join(TRASH).join(deleted["trash_id"].as_str().unwrap())).unwrap(),
            b"verified"
        );
    }
    #[test]
    fn final_checks_reject_stale_success_after_later_changes() {
        let f = Fixture::new();
        tool(
            f.root(),
            &json!({"action":"write","path":"fixture.txt","content":"ONE"}),
        )
        .unwrap();
        assert!(verify_final(f.root(), "fixture.txt", "write", Some("ONE"), None).is_ok());
        fs::write(f.0.join("fixture.txt"), b"TWO").unwrap();
        assert!(verify_final(f.root(), "fixture.txt", "write", Some("ONE"), None).is_err());
        let deleted = tool(f.root(), &json!({"action":"delete","path":"fixture.txt"})).unwrap();
        let id = deleted["trash_id"].as_str().unwrap();
        assert!(verify_final(f.root(), "fixture.txt", "delete", None, Some(id)).is_ok());
        fs::write(f.0.join("fixture.txt"), b"recreated").unwrap();
        assert!(verify_final(f.root(), "fixture.txt", "delete", None, Some(id)).is_err());
    }
    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let p = std::env::temp_dir().join(format!("candy-workspace-test-{}", Uuid::new_v4()));
            ensure_root(p.to_str().unwrap()).unwrap();
            Self(p)
        }
        fn root(&self) -> &str {
            self.0.to_str().unwrap()
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn traversal_and_windows_lexical_rejected() {
        let f = Fixture::new();
        assert!(tool(
            f.root(),
            &json!({"action":"write","path":(["C",":","/file"].concat()),"content":"bad"})
        )
        .is_err());
        for name in [
            "../escape",
            "/absolute",
            "a\\b",
            "//server/share",
            "file:ads",
            "CON",
            "nul.txt",
            "COM1.log",
            "LPT²",
            "a.",
            "a ",
            "a//b",
            "a/./b",
            ".candy-trash/x",
            "x\n",
        ] {
            assert!(
                tool(
                    f.root(),
                    &json!({"action":"write","path":name,"content":"bad"})
                )
                .is_err(),
                "{name}"
            );
        }
        assert!(tool(f.root(), &json!({"action":"delete","path":"."})).is_err());
    }
    #[test]
    fn files_atomic_limits_and_recoverable_delete() {
        let f = Fixture::new();
        tool(f.root(), &json!({"action":"mkdir","path":"project"})).unwrap();
        assert_eq!(projects(f.root()).unwrap(), vec!["project"]);
        tool(
            f.root(),
            &json!({"action":"write","path":"project/main.txt","content":"original"}),
        )
        .unwrap();
        assert!(tool(
            f.root(),
            &json!({"action":"write","path":"project/main.txt","content":"x".repeat(MAX_BYTES+1)})
        )
        .is_err());
        assert_eq!(
            read_file(&f.0.join("project/main.txt")).unwrap(),
            "original"
        );
        tool(
            f.root(),
            &json!({"action":"write","path":"project/main.txt","content":"new"}),
        )
        .unwrap();
        assert!(tool(
            f.root(),
            &json!({"action":"write","path":"project","content":"bad"})
        )
        .is_err());
        let deleted = tool(f.root(), &json!({"action":"delete","path":"project"})).unwrap();
        assert!(!f.0.join("project").exists());
        assert_eq!(
            read_file(
                &f.0.join(TRASH)
                    .join(deleted["trash_id"].as_str().unwrap())
                    .join("main.txt")
            )
            .unwrap(),
            "new"
        );
        assert!(projects(f.root()).unwrap().is_empty());
    }
    #[test]
    fn missing_parent_and_outside_preserved() {
        let f = Fixture::new();
        assert!(tool(
            f.root(),
            &json!({"action":"write","path":"missing/file","content":"bad"})
        )
        .is_err());
        assert!(!f.0.join("missing").exists());
        assert!(ensure_root("relative/path").is_err());
    }
    #[test]
    fn failed_atomic_publish_keeps_previous_file() {
        let f = Fixture::new();
        fs::write(f.0.join("saved.txt"), "original").unwrap();
        let result = write_atomic_using(
            &scope(f.root()).unwrap(),
            "saved.txt",
            "replacement",
            |_, _| Err("fixture publication failure".into()),
        );
        assert!(result.is_err());
        assert_eq!(
            fs::read_to_string(f.0.join("saved.txt")).unwrap(),
            "original"
        );
        assert_eq!(fs::read_dir(&f.0).unwrap().count(), 1);
    }
    #[test]
    fn bounded_listing_and_read() {
        let f = Fixture::new();
        for n in 0..501 {
            fs::write(f.0.join(format!("file-{n:03}")), "fixture").unwrap();
        }
        let result = tool(f.root(), &json!({"action":"list","path":"."})).unwrap();
        assert_eq!(result["entries"].as_array().unwrap().len(), MAX_ENTRIES);
        assert_eq!(result["truncated"], true);
        fs::write(f.0.join("oversize"), vec![b'x'; MAX_BYTES + 1]).unwrap();
        assert!(tool(f.root(), &json!({"action":"read","path":"oversize"})).is_err());
    }
    #[cfg(unix)]
    #[test]
    fn symlinks_rejected() {
        use std::os::unix::fs::symlink;
        let f = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("sentinel"), "outside").unwrap();
        symlink(&outside.0, f.0.join("link")).unwrap();
        for action in ["list", "read", "write", "mkdir", "delete"] {
            assert!(tool(
                f.root(),
                &json!({"action":action,"path":"link/sentinel","content":"bad"})
            )
            .is_err());
        }
        assert!(ensure_root(f.0.join("link/nested").to_str().unwrap()).is_err());
        assert_eq!(
            fs::read_to_string(outside.0.join("sentinel")).unwrap(),
            "outside"
        );
    }
    #[test]
    fn hard_links_cannot_expose_another_workspace() {
        let a = Fixture::new();
        let b = Fixture::new();
        fs::write(b.0.join("private.txt"), b"outside").unwrap();
        fs::hard_link(b.0.join("private.txt"), a.0.join("alias.txt")).unwrap();
        assert!(tool(a.root(), &json!({"action":"read","path":"alias.txt"})).is_err());
        assert!(tool(
            a.root(),
            &json!({"action":"write","path":"alias.txt","content":"changed"})
        )
        .is_err());
        assert_eq!(fs::read(b.0.join("private.txt")).unwrap(), b"outside");
    }
}
