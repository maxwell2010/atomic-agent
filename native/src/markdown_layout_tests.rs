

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



#[cfg(test)]

mod file_link_pointer_tests {

    use eframe::egui;

    use egui_commonmark::{CommonMarkCache, CommonMarkViewer, FileLinkHooks, FileLinkAction};

    use std::cell::RefCell;

    fn frame(ctx: &egui::Context, cache: &mut CommonMarkCache, text: &str, browser: bool,

        calls: &RefCell<Vec<(String, FileLinkAction)>>, events: Vec<egui::Event>) -> egui::FullOutput {

        let resolve = |name: &str| (name == "REPORT.md").then(|| "project/REPORT.md".to_owned());

        let open = |path: &str, browser: FileLinkAction| calls.borrow_mut().push((path.to_owned(), browser));

        let output = ctx.run(egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0,480.0))), events, ..Default::default() }, |ctx| {

            egui::CentralPanel::default().show(ctx, |ui| {

                CommonMarkViewer::new().file_links(FileLinkHooks { resolve: &resolve, open: &open, browser_enabled: browser }).show(ui, cache, text);

            });

        });

        assert!(!output.platform_output.commands.iter().any(|c| matches!(c, egui::OutputCommand::OpenUrl(_))), "local file action escaped to OS URL opener");

        output

    }

    fn text_center(output: &egui::FullOutput, text: &str) -> egui::Pos2 {

        fn find(shape: &egui::epaint::Shape, text: &str) -> Option<egui::Pos2> {

            match shape {

                egui::epaint::Shape::Text(t) if t.galley.job.text == text => Some(t.pos + t.galley.rect.center().to_vec2()),

                egui::epaint::Shape::Vec(shapes) => shapes.iter().find_map(|s| find(s,text)),

                _ => None,

            }

        }

        output.shapes.iter().find_map(|s| find(&s.shape,text)).unwrap_or_else(|| panic!("missing UI text {text}"))

    }

    fn click(ctx: &egui::Context, cache: &mut CommonMarkCache, text: &str, browser: bool,

        calls: &RefCell<Vec<(String,FileLinkAction)>>, pos: egui::Pos2, button: egui::PointerButton) -> egui::FullOutput {

        frame(ctx,cache,text,browser,calls,vec![egui::Event::PointerMoved(pos),egui::Event::PointerButton { pos, button, pressed:true, modifiers:Default::default() }]);

        frame(ctx,cache,text,browser,calls,vec![egui::Event::PointerButton { pos, button, pressed:false, modifiers:Default::default() }])

    }

    #[test]

    fn actual_left_click_inline_code_and_table_is_internal_file_action() {

        for text in ["See `REPORT.md` now.", "| File |\n| --- |\n| `REPORT.md` |\n"] {

            let ctx=egui::Context::default();let mut cache=CommonMarkCache::default();let calls=RefCell::new(Vec::new());

            let out=frame(&ctx,&mut cache,text,true,&calls,vec![]);let pos=text_center(&out,"REPORT.md");

            assert!(calls.borrow().is_empty());

            click(&ctx,&mut cache,text,true,&calls,pos,egui::PointerButton::Primary);

            assert_eq!(&*calls.borrow(), &[("project/REPORT.md".to_owned(),FileLinkAction::Open)]);

        }

    }

    #[test]

    fn context_browser_action_requires_enabled_capability() {

        for enabled in [true,false] {

            let ctx=egui::Context::default();let mut cache=CommonMarkCache::default();let calls=RefCell::new(Vec::new());let text="`REPORT.md`";

            let out=frame(&ctx,&mut cache,text,enabled,&calls,vec![]);let pos=text_center(&out,"REPORT.md");

            click(&ctx,&mut cache,text,enabled,&calls,pos,egui::PointerButton::Secondary);

            let menu=frame(&ctx,&mut cache,text,enabled,&calls,vec![]);

            let pos=text_center(&menu,"Предпросмотр в Chromium");

            click(&ctx,&mut cache,text,enabled,&calls,pos,egui::PointerButton::Primary);

            if enabled {assert_eq!(&*calls.borrow(),&[("project/REPORT.md".to_owned(),FileLinkAction::Preview)]);}

            else {assert!(calls.borrow().is_empty());}

        }

    }

    #[test]
    fn context_reveal_dispatches_without_browser_capability() {
        let ctx = egui::Context::default();
        let mut cache = CommonMarkCache::default();
        let calls = RefCell::new(Vec::new());
        let text = "`REPORT.md`";
        let output = frame(&ctx, &mut cache, text, false, &calls, vec![]);
        let reference = text_center(&output, "REPORT.md");
        click(&ctx, &mut cache, text, false, &calls, reference, egui::PointerButton::Secondary);
        let menu = frame(&ctx, &mut cache, text, false, &calls, vec![]);
        let reveal = text_center(&menu, "Показать в Проводнике");
        assert!(calls.borrow().is_empty());
        click(&ctx, &mut cache, text, false, &calls, reveal, egui::PointerButton::Primary);
        assert_eq!(&*calls.borrow(), &[("project/REPORT.md".to_owned(), FileLinkAction::Reveal)]);
    }

    #[test]

    fn fenced_code_reference_never_dispatches_even_when_clicked() {

        let ctx=egui::Context::default();let mut cache=CommonMarkCache::default();let calls=RefCell::new(Vec::new());let text="```text\nREPORT.md\n```";

        let out=frame(&ctx,&mut cache,text,true,&calls,vec![]);

        let pos=text_center(&out,"REPORT.md");

        click(&ctx,&mut cache,text,true,&calls,pos,egui::PointerButton::Primary);

        click(&ctx,&mut cache,text,true,&calls,pos,egui::PointerButton::Secondary);

        assert!(calls.borrow().is_empty());

    }

}
