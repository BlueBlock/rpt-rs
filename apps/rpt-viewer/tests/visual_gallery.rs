//! Layer 3 — Visual screenshot regression & contact-sheet generator for `rpt-viewer`.
//!
//! Run on demand with:
//! ```powershell
//! cargo test -p rpt-viewer --test visual_gallery -- --ignored --nocapture
//! ```
//! Captures crisp full-DPI PNGs of every viewer state into `target/rpt-viewer-gallery/` and writes
//! a clickable `index.html` contact sheet for visual review.

#![cfg(windows)]

mod common;

use common::{fixture_path, repo_root, ViewerHarness};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_F1};

#[test]
#[ignore = "generates visual PNG contact sheet into target/rpt-viewer-gallery/ on demand"]
fn generate_visual_contact_sheet() {
    let out_dir = repo_root().join("target").join("rpt-viewer-gallery");
    std::fs::create_dir_all(&out_dir).expect("create gallery dir");

    let mut cards: Vec<(&str, &str, &str)> = Vec::new();

    // 1. Welcome screen
    {
        let app = ViewerHarness::spawn(&[]);
        app.capture()
            .save_png(&out_dir.join("01-welcome.png"))
            .unwrap();
        cards.push((
            "01-welcome.png",
            "Welcome Screen",
            "Empty launch with dark chrome, drop target, and primary Open CTA",
        ));
        app.close_and_assert_clean();
    }

    // 2–4. Grouped report: Pages thumbnails, Group Tree Outline, Click-to-Inspect
    if let Some(grouped) = fixture_path("benbrahim777/China Orders, Grouped with dsct.rpt") {
        let g = grouped.to_string_lossy().to_string();
        let app = ViewerHarness::spawn(&[&g]);
        app.capture()
            .save_png(&out_dir.join("02-grouped-pages.png"))
            .unwrap();
        cards.push((
            "02-grouped-pages.png",
            "Pages Thumbnails",
            "Live GDI-rendered sidebar page thumbnails + Fit Width viewport",
        ));

        app.click_logical(100, 64);
        app.capture()
            .save_png(&out_dir.join("03-grouped-outline.png"))
            .unwrap();
        cards.push((
            "03-grouped-outline.png",
            "Group Tree Outline",
            "Crystal-style GroupHeader outline with page jump badges",
        ));

        app.click_logical(224, 64);
        app.click_logical(540, 145);
        app.capture()
            .save_png(&out_dir.join("04-grouped-inspect.png"))
            .unwrap();
        cards.push((
            "04-grouped-inspect.png",
            "Click-to-Inspect + Copy Text",
            "Cyan selection box + Report Summary, object metadata, and Copy Text button",
        ));

        app.press_key(VK_F1);
        app.capture()
            .save_png(&out_dir.join("10-shortcuts-help.png"))
            .unwrap();
        cards.push((
            "10-shortcuts-help.png",
            "Keyboard Shortcuts Overlay (F1)",
            "Centered dark modal reference card for every viewer shortcut & control",
        ));
        app.close_and_assert_clean();
    }

    // 9. Parameterized report: interactive Params tab
    if let Some(prpt) = fixture_path("synthetic/param_kind_discrete.rpt") {
        let p = prpt.to_string_lossy().to_string();
        let app = ViewerHarness::spawn(&[&p]);
        app.click_logical(162, 64);
        app.capture()
            .save_png(&out_dir.join("09-params-tab.png"))
            .unwrap();
        cards.push((
            "09-params-tab.png",
            "Interactive Parameters Tab",
            "Live report parameter inspector, inline value editor, and Apply & Re-render",
        ));
        app.close_and_assert_clean();
    }

    // 5–8. Cross-Tab: Live Find + Print Preview (1-Up, Printer Dropdown, 2-Up Grayscale + Range)
    if let Some(crosstab) = fixture_path("benbrahim777/Canada - Cross Tab.rpt") {
        let c = crosstab.to_string_lossy().to_string();
        let app = ViewerHarness::spawn(&[&c, "--find", "Competition"]);
        app.capture()
            .save_png(&out_dir.join("05-crosstab-find.png"))
            .unwrap();
        cards.push((
            "05-crosstab-find.png",
            "Live Find Highlight",
            "Inline Find bar with 1/1 amber badge and amber match highlight box",
        ));

        // Open Print Preview
        app.click_logical(176, 23);
        app.capture()
            .save_png(&out_dir.join("06-print-preview-1up.png"))
            .unwrap();
        cards.push((
            "06-print-preview-1up.png",
            "Print Preview — 1-Up Color",
            "Printer dropdown, live WYSIWYG sheet, and dashed printable margin guides",
        ));

        // Open floating Printer Dropdown
        app.click_logical(158, 118);
        app.capture()
            .save_png(&out_dir.join("07-print-preview-dropdown.png"))
            .unwrap();
        cards.push((
            "07-print-preview-dropdown.png",
            "Print Preview — Printer Dropdown",
            "Expanded dark popover listing live Windows Print Spooler printers",
        ));

        // Dismiss dropdown, select Range + Copies 2 + Grayscale + 2-Up Spread
        app.press_key(VK_ESCAPE);
        app.click_logical(250, 192);
        app.click_logical(286, 269);
        app.click_logical(230, 332);
        app.click_logical(230, 394);
        app.capture()
            .save_png(&out_dir.join("08-print-preview-2up-gray.png"))
            .unwrap();
        cards.push((
            "08-print-preview-2up-gray.png",
            "Print Preview — 2-Up Grayscale + Range",
            "Side-by-side 2-Up spread in luminance grayscale with custom range & 2 copies",
        ));
        app.close_and_assert_clean();
    }

    let mut html = String::from(
        "<!doctype html><html lang='en'><head><meta charset='utf-8'>\
         <title>rpt-viewer Visual Test Gallery</title>\
         <style>\
         body{margin:0;padding:24px;background:#0f1218;color:#e6ebf5;font-family:'Segoe UI',system-ui,sans-serif;}\
         h1{margin:0 0 8px;font-size:24px;}\
         p.sub{margin:0 0 24px;color:#8f9bb3;}\
         .grid{display:grid;grid-template-columns:repeat(auto-fit,minmax(520px,1fr));gap:20px;}\
         .card{background:#151921;border:1px solid #2a3140;border-radius:10px;overflow:hidden;}\
         .card img{width:100%;display:block;border-bottom:1px solid #2a3140;}\
         .meta{padding:12px 16px;}\
         .meta h2{margin:0 0 4px;font-size:15px;color:#38bdf8;}\
         .meta p{margin:0;font-size:13px;color:#8f9bb3;}\
         </style></head><body>\
         <h1>rpt-viewer Visual Test Gallery</h1>\
         <p class='sub'>Automated full-DPI captures from <code>apps/rpt-viewer/tests/visual_gallery.rs</code></p>\
         <div class='grid'>",
    );
    for (file, title, desc) in &cards {
        html.push_str(&format!(
            "<div class='card'><a href='{file}' target='_blank'><img src='{file}' alt='{title}'></a>\
             <div class='meta'><h2>{title}</h2><p>{desc}</p></div></div>"
        ));
    }
    html.push_str("</div></body></html>");
    let index_path = out_dir.join("index.html");
    std::fs::write(&index_path, html).expect("write index.html");
    eprintln!(
        "Wrote {} screenshots + contact sheet to {}",
        cards.len(),
        index_path.display()
    );
}
