#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
mod api;
mod app;
mod boundary;
mod file_links;
mod explorer;
mod file_diff;
mod gguf;
mod gguf_runtime;
mod gguf_setup;
mod gguf_panel;
mod model_picker;
mod icon;
mod local_runtime;
#[cfg(test)]
mod markdown_layout_tests;
mod services;
mod state;
mod streaming;
mod task;
mod types;
mod ui_theme;
mod updater;
mod workspace;
use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let value = |flag: &str| args.windows(2).find(|p| p[0] == flag).map(|p| p[1].clone());
    let data = value("--data-dir")
        .map(PathBuf::from)
        .unwrap_or_else(state::default_data_dir);
    let mut initial = match state::load(&data) {
        Ok(v) => v,
        Err(e) => {
            startup_error(&e);
            return Ok(());
        }
    };
    if !data.join("state.json").exists() {
        if let Ok(config) = services::connection_defaults() {
            initial.config = config;
        }
    }
    if initial.config.auto_updates
        && !args.iter().any(|a| {
            a == "--self-check"
                || a == "--import"
                || a == "--import-only"
                || a == "--service-check-only"
        })
    {
        match updater::dispatch(&data) {
            Ok(true) => return Ok(()),
            Err(e) => startup_error(&e),
            _ => {}
        }
    }
    if let Some(root) = value("--workspace") {
        initial.config.workspace = root;
    }
    if initial.config.workspace.is_empty() {
        initial.config.workspace = std::env::var_os("USERPROFILE")
            .map(PathBuf::from)
            .unwrap_or_else(|| data.clone())
            .join("Documents")
            .join("Atomic Agent Projects")
            .to_string_lossy()
            .to_string();
    }
    if let Some(path) = value("--import") {
        if let Err(e) = state::import_backup(&mut initial, &PathBuf::from(path)) {
            startup_error(&e);
            return Ok(());
        }
    }
    if let Some(provider) = value("--provider") {
        initial.config.provider = provider;
    }
    if let Some(model) = value("--model") {
        initial.config.model = model;
    }
    if let Some(gateway) = value("--gateway") {
        initial.config.gateway = gateway;
    }
    if let Err(e) = boundary::validate(&initial.config.workspace, &data) {
        startup_error(&e);
        return Ok(());
    }
    if args.iter().any(|a| a == "--service-check-only") {
        let result = services::start_existing();
        let report = serde_json::json!({"ok":result.is_ok(),"message":result.unwrap_or_else(|e|e)});
        if let Some(path) = value("--report") {
            let _ = std::fs::write(path, report.to_string());
        }
        return Ok(());
    }
    if args.iter().any(|a| a == "--self-check") {
        let health = api::health(&initial.config);
        let report = serde_json::json!({"application":"Atomic Agent","native":true,"version":env!("CARGO_PKG_VERSION"),"chats":initial.chats.len(),"snapshots":initial.snapshots.len(),"trash":initial.trash.len(),"profiles":initial.prefs.profiles.len(),"workspace":initial.config.workspace,"provider_ok":health.is_ok(),"provider_configured":!initial.config.provider.trim().is_empty(),"gateway_configured":!initial.config.gateway.trim().is_empty(),"setup_complete":initial.config.setup_complete,"browser_profile":"none"});
        if let Some(path) = value("--report") {
            let _ = std::fs::write(path, report.to_string());
        }
        println!("{report}");
        return Ok(());
    }
    if initial.chats.is_empty() {
        let _ = state::new_dialog(&mut initial, None);
    }
    if let Err(e) = state::save(&data, &initial) {
        startup_error(&e);
        return Ok(());
    }
    if args.iter().any(|a| a == "--import-only") {
        return Ok(());
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([760.0, 520.0])
            .with_icon(eframe::egui::IconData {
                rgba: icon::rgba(64),
                width: 64,
                height: 64,
            }),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    if let Err(error) = eframe::run_native(
        "Atomic Agent",
        options,
        Box::new(move |cc| Ok(Box::new(app::CandyApp::new(cc, data, initial)))),
    ) {
        startup_error(&format!(
            "Не удалось открыть окно Atomic Agent. Проверьте графический драйвер.\n{error}"
        ));
    }
    Ok(())
}

fn startup_error(text: &str) {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "user32")]
        extern "system" {
            fn MessageBoxW(
                hwnd: *mut std::ffi::c_void,
                text: *const u16,
                title: *const u16,
                flags: u32,
            ) -> i32;
        }
        let message: Vec<u16> = std::ffi::OsStr::new(text)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let title: Vec<u16> = "Atomic Agent".encode_utf16().chain(Some(0)).collect();
        unsafe {
            MessageBoxW(std::ptr::null_mut(), message.as_ptr(), title.as_ptr(), 0x10);
        }
    }
    #[cfg(not(windows))]
    eprintln!("Atomic Agent: {text}");
}
