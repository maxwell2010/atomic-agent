
#[cfg(test)]
mod loose_list_geometry {
    use egui_commonmark::{CommonMarkCache, CommonMarkViewer};
    use eframe::egui;
    fn render(text: &str, width: f32) -> Vec<(String, egui::Pos2, std::sync::Arc<egui::Galley>)> {
        render_with_style(text, width, false)
    }
    fn render_with_style(text: &str, width: f32, app_style: bool) -> Vec<(String, egui::Pos2, std::sync::Arc<egui::Galley>)> {
        let ctx = egui::Context::default();
        if app_style {
            ctx.style_mut(|style| {
                style.text_styles.insert(egui::TextStyle::Body, egui::FontId::proportional(15.0));
                style.spacing.interact_size.y = 40.0;
            });
        }
        let mut cache = CommonMarkCache::default();
        let output = ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 1800.0))), ..Default::default() }, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| { CommonMarkViewer::new().show(ui, &mut cache, text); });
        });
        fn collect(shape: egui::epaint::Shape, out: &mut Vec<(String, egui::Pos2, std::sync::Arc<egui::Galley>)>) {
            match shape {
                egui::epaint::Shape::Text(t) => out.push((t.galley.job.text.clone(), t.pos, t.galley)),
                egui::epaint::Shape::Vec(v) => for s in v { collect(s, out); },
                _ => {}
            }
        }
        let mut out = Vec::new();
        for s in output.shapes { collect(s.shape, &mut out); }
        out
    }
    #[test]
    fn loose_numbers_nine_ten_align_and_wrap_under_text() {
        for width in [240.0, 680.0] {
            let shapes = render("9. Firstitem long paragraph with enough words to wrap across several lines in a narrow chat window and retain its hanging indentation.\n\n10. Seconditem another paragraph.\n", width);
            for (marker, first) in [("9.", "Firstitem"), ("10.", "Seconditem")] {
                let m = shapes.iter().find(|s| s.0 == marker).unwrap();
                let t = shapes.iter().find(|s| s.0.starts_with(first)).unwrap();
                assert!((m.1.y - t.1.y).abs() <= 2.0, "{marker} marker {:?} paragraph {:?}", m.1, t.1);
                assert!(t.1.x > m.1.x + m.2.rect.width());
                if width < 300.0 && first == "Firstitem" {
                    assert!(t.2.rows.len() > 1);
                    for row in &t.2.rows { assert!(row.rect.min.x.abs() < 1.0, "wrapped line changed text indent"); }
                }
            }
        }
    }
    #[test]
    fn app_sized_bold_first_and_inline_code_share_marker_baseline() {
        for width in [240.0, 680.0] {
            let shapes = render_with_style("9. **Bold first.** paragraph inline `code` followed by enough words to wrap naturally across several lines in the narrow chat.\n\n10. **Bold second.** paragraph inline `other` continues.\n", width, true);
            let baseline = |shape: &(String, egui::Pos2, std::sync::Arc<egui::Galley>)| shape.1.y + shape.2.rows[0].glyphs[0].pos.y;
            for (marker, text) in [("9.", "Bold first."), ("10.", "Bold second.")] {
                let m = shapes.iter().find(|s| s.0 == marker).unwrap();
                let t = shapes.iter().find(|s| s.0 == text).unwrap();
                assert!((baseline(m) - baseline(t)).abs() <= 2.0,
                    "width {width}: {marker} baseline {} vs bold {}", baseline(m), baseline(t));
                assert!(t.1.x > m.1.x + m.2.rect.width());
            }
            for code in ["code", "other"] { assert!(shapes.iter().any(|s| s.0 == code)); }
            let first = shapes.iter().find(|s| s.0 == "Bold first.").unwrap();
            let paragraph = shapes.iter().find(|s| s.0.starts_with(" paragraph inline")).unwrap();
            assert!((baseline(first) - baseline(paragraph)).abs() <= 2.0);
        }
    }
    #[test]
    fn later_paragraph_nested_list_fence_and_table_survive() {
        let shapes = render("9. Parentfirst\n\n   Parentsecond\n\n   1. Nestedfirst\n\n      Nestedsecond\n\n   ```rust\n   let preserved = 42;\n   ```\n\n10. Lastitem\n\n| HeaderA | HeaderB |\n| --- | --- |\n| CellA | CellB |\n", 500.0);
        let find = |prefix: &str| shapes.iter().find(|s| s.0.starts_with(prefix)).unwrap();
        assert!(find("Parentsecond").1.y > find("Parentfirst").1.y);
        assert!(find("Nestedfirst").1.x > find("Parentfirst").1.x);
        assert!(find("Nestedsecond").1.y > find("Nestedfirst").1.y);
        for expected in ["let preserved = 42;", "Lastitem", "HeaderA", "HeaderB", "CellA", "CellB"] {
            assert!(shapes.iter().any(|s| s.0.contains(expected)), "missing block {expected}");
        }
    }
}
