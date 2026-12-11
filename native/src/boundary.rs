//! Keep model-writable projects separate from Candy and optional host services.
use std::{
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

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

/// Canonicalize the existing ancestor, preserving absent suffixes without creating them.
fn resolved(path: &Path) -> Result<PathBuf, String> {
    let input = path
        .to_str()
        .ok_or("Путь содержит неподдерживаемые символы")?;
    // canonicalize/current_exe may return the local extended drive form on Windows.
    // Accept that form for protected paths, but never extended UNC/device namespaces.
    #[cfg(windows)]
    let raw = match input.strip_prefix("\\\\?\\") {
        Some(rest)
            if rest.as_bytes().get(1) == Some(&b':')
                && rest.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) =>
        {
            rest
        }
        _ => input,
    };
    #[cfg(not(windows))]
    let raw = input;
    let path = Path::new(raw);
    if raw.is_empty()
        || raw.len() > 4096
        || raw.chars().any(char::is_control)
        || !path.is_absolute()
        || raw.starts_with("\\\\")
        || raw.starts_with("//")
        || path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
    {
        return Err("Нужен абсолютный локальный путь без переходов".into());
    }
    let mut existing = None;
    for ancestor in path.ancestors() {
        match fs::symlink_metadata(ancestor) {
            Ok(meta) => {
                if linked(&meta) || !meta.is_dir() {
                    return Err("Ссылки, junction и файлы вместо каталогов запрещены".into());
                }
                if existing.is_none() {
                    existing = Some(ancestor);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            Err(_) => return Err("Не удалось проверить границы каталогов".into()),
        }
    }
    let ancestor = existing.ok_or("Родительский каталог недоступен")?;
    let mut normalized = fs::canonicalize(ancestor).map_err(|_| "Не удалось проверить путь")?;
    normalized.push(
        path.strip_prefix(ancestor)
            .map_err(|_| "Некорректный путь")?,
    );
    Ok(normalized)
}

fn components(path: &Path) -> Vec<String> {
    path.components()
        .map(|c| {
            let value = c.as_os_str().to_string_lossy().into_owned();
            if cfg!(windows) {
                value.to_lowercase()
            } else {
                value
            }
        })
        .collect()
}
fn overlap(a: &Path, b: &Path) -> bool {
    let (a, b) = (components(a), components(b));
    a.starts_with(&b) || b.starts_with(&a)
}
fn separated(workspace: &Path, protected: &[PathBuf]) -> Result<(), String> {
    let workspace = resolved(workspace)?;
    for root in protected {
        if overlap(&workspace, &resolved(root)?) {
            return Err("Рабочая папка пересекается с данными или программами Atomic Agent и установленных служб. Выберите отдельную папку проектов".into());
        }
    }
    Ok(())
}

fn legacy_paths(profile: &Path) -> Result<Vec<PathBuf>, String> {
    match fs::symlink_metadata(profile) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(_) => return Err("Не удалось проверить профиль установленных служб".into()),
        Ok(meta) => {
            if linked(&meta) || !meta.is_file() || meta.len() > 65536 {
                return Err("Небезопасный профиль установленных служб".into());
            }
        }
    }
    // Validate its parent chain too; do not follow a junction to another profile.
    resolved(profile.parent().ok_or("Нет папки профиля")?)?;
    let mut bytes = Vec::new();
    fs::File::open(profile)
        .map_err(|_| "Профиль служб недоступен")?
        .take(65537)
        .read_to_end(&mut bytes)
        .map_err(|_| "Не удалось прочитать профиль служб")?;
    if bytes.len() > 65536 {
        return Err("Слишком большой профиль служб".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| "Поврежден профиль установленных служб")?;
    let object = value
        .as_object()
        .ok_or("Некорректный профиль установленных служб")?;
    let mut paths = Vec::new();
    for key in ["InstallDir", "DataDir"] {
        // An existing but malformed profile fails closed rather than removing protection.
        let raw = object
            .get(key)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or("В профиле служб отсутствуют каталоги установки")?;
        let path = PathBuf::from(raw);
        resolved(&path)?;
        paths.push(path);
    }
    Ok(paths)
}

pub fn validate(workspace: &str, data: &Path) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|_| "Не удалось определить папку Atomic Agent")?;
    let mut protected = vec![
        data.to_owned(),
        exe.parent()
            .ok_or("Не удалось определить папку Atomic Agent")?
            .to_owned(),
    ];
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        protected.extend(legacy_paths(
            &PathBuf::from(local).join("AtomicAgent/launcher.json"),
        )?);
    }
    separated(Path::new(workspace), &protected)?;
    crate::workspace::ensure_root(workspace)?;
    // Recheck after creation; protected missing paths are never created here.
    separated(Path::new(workspace), &protected)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn temp() -> PathBuf {
        let p = std::env::temp_dir().join(format!("candy-boundary-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&p).unwrap();
        p
    }
    #[test]
    fn exact_ancestor_child_and_component_boundary() {
        let root = temp();
        let protected = root.join("app");
        fs::create_dir(&protected).unwrap();
        for path in [&root, &protected, &protected.join("projects")] {
            assert!(separated(path, &[protected.clone()]).is_err());
        }
        assert!(separated(&root.join("application"), &[protected]).is_ok());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn missing_protected_and_project_paths_are_not_created() {
        let root = temp();
        let data = root.join("missing/data");
        let project = root.join("projects/new");
        assert!(separated(&project, &[data.clone()]).is_ok());
        assert!(!data.exists());
        assert!(!project.exists());
        assert!(separated(&root.join("missing"), &[data]).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn relative_traversal_and_file_parents_fail() {
        let root = temp();
        assert!(resolved(Path::new("relative")).is_err());
        assert!(resolved(&root.join("../escape")).is_err());
        let file = root.join("file");
        fs::write(&file, b"x").unwrap();
        assert!(resolved(&file.join("child")).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn bounded_optional_legacy_metadata() {
        let root = temp();
        let profile = root.join("launcher.json");
        assert!(legacy_paths(&profile).unwrap().is_empty());
        let install = root.join("install");
        let data = root.join("data");
        fs::write(
            &profile,
            serde_json::to_vec(
                &serde_json::json!({"InstallDir":install,"DataDir":data,"Unrelated":"ignored"}),
            )
            .unwrap(),
        )
        .unwrap();
        let protected = legacy_paths(&profile).unwrap();
        assert_eq!(protected.len(), 2);
        assert!(separated(&root, &protected).is_err());
        fs::write(&profile, b"{}").unwrap();
        assert!(legacy_paths(&profile).is_err());
        fs::write(&profile, vec![b' '; 65537]).unwrap();
        assert!(legacy_paths(&profile).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn linked_missing_ancestor_and_profile_fail_closed() {
        use std::os::unix::fs::symlink;
        let root = temp();
        let real = root.join("real");
        fs::create_dir(&real).unwrap();
        let link = root.join("link");
        symlink(&real, &link).unwrap();
        assert!(resolved(&link.join("missing")).is_err());
        let source = real.join("profile");
        fs::write(&source, b"{}").unwrap();
        let profile = root.join("launcher.json");
        symlink(source, &profile).unwrap();
        assert!(legacy_paths(&profile).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn windows_case_is_insensitive_and_component_based() {
        let upper = ["C", r":\Data\Candy"].concat();
        let child = ["c", r":\data\candy\child"].concat();
        let sibling = ["c", r":\data\candy-other"].concat();
        assert!(overlap(Path::new(&upper), Path::new(&child)));
        assert!(!overlap(Path::new(&upper), Path::new(&sibling)));
        let root = temp();
        let extended = fs::canonicalize(&root).unwrap();
        assert_eq!(resolved(&root).unwrap(), resolved(&extended).unwrap());
        fs::remove_dir_all(root).unwrap();
    }
}
