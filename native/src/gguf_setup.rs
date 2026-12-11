//! Discovery of an already reviewed, installed CPU adapter only.
//! This module never downloads, builds, pulls, writes receipts or starts services.
use crate::gguf_runtime::{self, AdapterApproval};
use std::{path::Path, sync::atomic::{AtomicBool, Ordering}};

// Machine-specific reviewed fallback, not an image available on all installations.
// The other historical images have no approved provenance record here.
const APPROVED_LOCAL_IMAGE: &str = "sha256:fff33ddf4e855201fdbe3d9510f84741c5184a5df04c2455ec76f03cd5f2aeea";

fn candidate() -> AdapterApproval {
    AdapterApproval {
        image_id: APPROVED_LOCAL_IMAGE.into(),
        recipe_sha256: gguf_runtime::recipe_sha256(),
        runtime_archive_sha256: gguf_runtime::RUNTIME_ARCHIVE_SHA256.into(),
    }
}
fn existing_using(mut check: impl FnMut(&AdapterApproval) -> Result<(), String>) -> Result<Option<AdapterApproval>, String> {
    let approval = candidate();
    // Missing Docker, missing image and a failed exact-image inspection all fail closed.
    // None is discovery failure, never permission to install or pull anything.
    if check(&approval).is_ok() { Ok(Some(approval)) } else { Ok(None) }
}
/// Worker-only inspection. The data argument is reserved; no files are read or written.
pub fn existing(_data: &Path) -> Result<Option<AdapterApproval>, String> {
    existing_using(gguf_runtime::available)
}
/// Explicit Connect worker. Uses only the reviewed local image, without installation.
pub fn ensure(data: &Path, cancel: &AtomicBool, mut progress: impl FnMut(String)) -> Result<AdapterApproval, String> {
    if cancel.load(Ordering::Relaxed) { return Err("Проверка CPU-адаптера отменена".into()); }
    progress("Проверка уже установленного CPU-адаптера. Загрузка и установка не выполняются".into());
    let found = existing(data)?;
    if cancel.load(Ordering::Relaxed) { return Err("Проверка CPU-адаптера отменена".into()); }
    found.ok_or_else(|| "Проверенный CPU-движок не найден или недоступен. Эта версия использует только ранее установленный одобренный адаптер; автоматическая установка не выполняется. Проверьте Docker Desktop и подготовку движка.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn discovery_only_checks_exact_reviewed_image_and_pinned_provenance() {
        let mut calls = 0;
        let result = existing_using(|a| {
            calls += 1;
            assert_eq!(a.image_id, APPROVED_LOCAL_IMAGE);
            assert_eq!(a.recipe_sha256, gguf_runtime::recipe_sha256());
            assert_eq!(a.runtime_archive_sha256, gguf_runtime::RUNTIME_ARCHIVE_SHA256);
            Ok(())
        }).unwrap().unwrap();
        assert_eq!(calls, 1);
        assert_eq!(result.image_id, APPROVED_LOCAL_IMAGE);
        assert!(existing_using(|_| Err("unavailable".into())).unwrap().is_none());
    }
    #[test]
    fn cancelled_check_has_no_progress_inspection_or_filesystem_side_effects() {
        let result = ensure(Path::new("unused"), &AtomicBool::new(true), |_| panic!("cancelled before discovery"));
        assert!(result.unwrap_err().contains("отменена"));
    }
}
