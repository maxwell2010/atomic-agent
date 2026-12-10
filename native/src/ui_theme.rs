//! Native theme and the regular Phosphor 2.1.2 icon font.
use eframe::egui::{self, Color32, FontFamily, FontId, RichText, Stroke};

pub const MAIN: Color32 = Color32::from_rgb(24, 24, 24);
pub const SIDEBAR: Color32 = Color32::from_rgb(32, 32, 32);
pub const TEXT: Color32 = Color32::from_rgb(238, 238, 238);
pub const MUTED: Color32 = Color32::from_rgb(153, 153, 153);
pub const BORDER: Color32 = Color32::from_rgb(52, 52, 52);
pub const SELECTED: Color32 = Color32::from_rgb(48, 48, 48);
const FONT: &[u8] = include_bytes!("../assets/phosphor/Phosphor.ttf");
const ICON_FAMILY: &str = "candy-icons";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Icon {
    Sidebar,
    Home,
    NewChat,
    Folder,
    Search,
    Settings,
    More,
    Plus,
    ArrowUp,
    Stop,
    Files,
    Browser,
    Run,
    Archive,
    Close,
    ChevronDown,
    Check,
    Back,
    Chats,
    Globe,
    Code,
    Dots,
    Send,
    Copy,
}

impl Icon {
    // Code points are from package/src/regular/style.css, not Unicode substitutes.
    pub const fn glyph(self) -> char {
        match self {
            Self::Sidebar => '\u{ec24}',
            Self::Home => '\u{e2c2}',
            Self::NewChat => '\u{e34c}',
            Self::Folder => '\u{e24a}',
            Self::Search => '\u{e30c}',
            Self::Settings => '\u{e272}',
            Self::More | Self::Dots => '\u{e1fe}',
            Self::Plus => '\u{e3d4}',
            Self::ArrowUp | Self::Send => '\u{e08e}',
            Self::Stop => '\u{e45e}',
            Self::Files => '\u{e710}',
            Self::Browser | Self::Globe => '\u{e288}',
            Self::Run => '\u{e3d0}',
            Self::Archive => '\u{e00c}',
            Self::Close => '\u{e4f6}',
            Self::ChevronDown => '\u{e136}',
            Self::Check => '\u{e182}',
            Self::Back => '\u{e058}',
            Self::Chats => '\u{e17e}',
            Self::Code => '\u{e1bc}',
            Self::Copy => '\u{e1ca}',
        }
    }
}

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts
        .font_data
        .insert(ICON_FAMILY.into(), egui::FontData::from_static(FONT).into());
    // Keep icon glyphs out of normal text fallback, including Cyrillic body text.
    fonts.families.insert(
        FontFamily::Name(ICON_FAMILY.into()),
        vec![ICON_FAMILY.into()],
    );
    #[cfg(windows)]
    if let Some(windows) = std::env::var_os("WINDIR") {
        let path = std::path::PathBuf::from(windows)
            .join("Fonts")
            .join("segoeui.ttf");
        if let Ok(bytes) = std::fs::read(path) {
            if bytes.len() < 32 * 1024 * 1024 {
                fonts.font_data.insert(
                    "candy-segoe-ui".into(),
                    egui::FontData::from_owned(bytes).into(),
                );
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(0, "candy-segoe-ui".into());
            }
        }
    }
    ctx.set_fonts(fonts);
}

pub fn configure(ctx: &egui::Context) {
    install_fonts(ctx);
    let mut style = (*ctx.style()).clone();
    let mut visuals = egui::Visuals::dark();
    visuals.override_text_color = Some(TEXT);
    visuals.panel_fill = MAIN;
    visuals.window_fill = SIDEBAR;
    visuals.extreme_bg_color = MAIN;
    visuals.faint_bg_color = SIDEBAR;
    visuals.window_stroke = Stroke::new(1.0_f32, BORDER);
    visuals.selection.bg_fill = SELECTED;
    visuals.selection.stroke = Stroke::new(1.0_f32, TEXT);
    for widget in [
        &mut visuals.widgets.noninteractive,
        &mut visuals.widgets.inactive,
    ] {
        widget.bg_fill = SIDEBAR;
        widget.weak_bg_fill = SIDEBAR;
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
        widget.fg_stroke = Stroke::new(1.0_f32, TEXT);
        widget.corner_radius = egui::CornerRadius::same(6);
    }
    for widget in [
        &mut visuals.widgets.hovered,
        &mut visuals.widgets.active,
        &mut visuals.widgets.open,
    ] {
        widget.bg_fill = SELECTED;
        widget.weak_bg_fill = SELECTED;
        widget.bg_stroke = Stroke::new(1.0_f32, BORDER);
        widget.fg_stroke = Stroke::new(1.0_f32, TEXT);
        widget.corner_radius = egui::CornerRadius::same(6);
    }
    style.visuals = visuals;
    style.spacing.item_spacing = egui::vec2(8.0, 6.0);
    style.spacing.button_padding = egui::vec2(8.0, 6.0);
    style.spacing.interact_size = egui::vec2(28.0, 28.0);
    for (kind, size) in [
        (egui::TextStyle::Body, 14.0),
        (egui::TextStyle::Button, 14.0),
        (egui::TextStyle::Small, 13.0),
        (egui::TextStyle::Heading, 18.0),
    ] {
        style
            .text_styles
            .insert(kind, FontId::new(size, FontFamily::Proportional));
    }
    style
        .text_styles
        .insert(egui::TextStyle::Monospace, FontId::monospace(13.0));
    ctx.set_style(style);
}

pub fn icon(icon: Icon, size: f32) -> RichText {
    RichText::new(icon.glyph().to_string())
        .font(FontId::new(size, FontFamily::Name(ICON_FAMILY.into())))
}

pub fn icon_text(value: Icon, size: f32) -> RichText {
    icon(value, size)
}

pub fn icon_button(ui: &mut egui::Ui, value: Icon, label: &str, size: f32) -> egui::Response {
    let response = ui
        .scope(|ui| {
            ui.spacing_mut().button_padding = egui::Vec2::ZERO;
            ui.add(
                egui::Button::new(icon(value, size))
                    .frame(false)
                    .min_size(egui::Vec2::splat((size + 16.0).max(28.0))),
            )
        })
        .inner;
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), label)
    });
    response.on_hover_text(label)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn genuine_font_and_library_mapping() {
        assert_eq!(&FONT[..4], &[0, 1, 0, 0]);
        assert_eq!(FONT.len(), 488636);
        assert_eq!(Icon::Sidebar.glyph(), '\u{ec24}');
        assert_eq!(Icon::Chats.glyph(), '\u{e17e}');
        assert_eq!(Icon::Copy.glyph(), '\u{e1ca}');
        assert_eq!(Icon::Send.glyph(), Icon::ArrowUp.glyph());
    }
    #[test]
    fn theme_keeps_icons_separate_from_text() {
        let ctx = egui::Context::default();
        configure(&ctx);
        assert_eq!(ctx.style().visuals.panel_fill, MAIN);
        assert_eq!(ctx.style().text_styles[&egui::TextStyle::Body].size, 14.0);
        let _ = ctx.run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.label("Candy: Проекты и сообщения");
                let r = icon_button(ui, Icon::Search, "Поиск", 20.0);
                assert!(r.rect.width() >= 36.0);
            });
        });
    }
}
