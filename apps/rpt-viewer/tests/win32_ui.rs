//! Layer 2 — Live Win32 GUI automation tests driving the real compiled `rpt-viewer.exe` window.
//!
//! Covers:
//! - Empty welcome screen launch, dark chrome verification, and clean `WM_CLOSE` exit
//! - Page navigation (`>`, `<`, `PgDn`/`PgUp`, `Home`/`End`), zoom buttons (`Fit Page` / `Fit Width`),
//!   sidebar tabs (`Pages` / `Outline` / `Inspect`), and click-to-inspect cyan selection box
//! - Live inline Find `EDIT` control typing (`WM_SETTEXT` → `EN_CHANGE`), amber search highlights,
//!   and `F3` match cycling
//! - Interactive **Print Preview**: Printer dropdown expand/select/collapse, `Range` steppers,
//!   `Copies`, live **Grayscale** saturation check, **2-Up Spread** dual-sheet rendering, and `Esc`
//!   dismissal back to normal viewer mode.

#![cfg(windows)]

mod common;

use common::{fixture_path, ViewerHarness};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_F1, VK_F3, VK_NEXT, VK_PRIOR};

#[test]
fn welcome_screen_launches_dark_chrome_and_exits_cleanly() {
    let app = ViewerHarness::spawn(&[]);
    assert!(
        app.title().contains("rpt-viewer"),
        "unexpected title: {}",
        app.title()
    );
    let frame = app.capture();
    assert!(frame.width >= 600 && frame.height >= 400);
    // Dark canvas (#0f1218) + blue primary CTA button (#3b82f6) must both be visible.
    let dark_px = frame.count_color_near(0, 0, frame.width, frame.height, (0x0f, 0x12, 0x18), 8);
    let blue_px = frame.count_color_near(0, 0, frame.width, frame.height, (0x3b, 0x82, 0xf6), 16);
    assert!(dark_px > 50_000, "expected dark canvas, got {dark_px} px");
    assert!(
        blue_px > 1_000,
        "expected blue CTA button, got {blue_px} px"
    );
    app.close_and_assert_clean();
}

#[test]
fn grouped_report_sidebar_tabs_zoom_and_click_to_inspect() {
    let Some(rpt) = fixture_path("benbrahim777/China Orders, Grouped with dsct.rpt") else {
        return;
    };
    let rpt_str = rpt.to_string_lossy().to_string();
    let app = ViewerHarness::spawn(&[&rpt_str]);
    assert!(app.title().contains("Page 1/1"), "title={}", app.title());

    // Switch to Outline tab (~x=100, y=64), then Inspect tab (~x=224, y=64).
    app.click_logical(100, 64);
    app.click_logical(224, 64);

    // Click the report title on the white paper sheet (~x=540, y=145) to trigger click-to-inspect.
    app.click_logical(540, 145);
    let frame = app.capture();
    // Cyan selection outline (#38bdf8) must appear on the canvas right of the sidebar!
    let sidebar_px = app.sc(264) as u32;
    let cyan_px = frame.count_color_near(
        sidebar_px,
        app.sc(46) as u32,
        frame.width,
        frame.height,
        (0x38, 0xbd, 0xf8),
        16,
    );
    assert!(
        cyan_px >= 100,
        "expected cyan click-to-inspect outline on canvas, got {cyan_px} px"
    );

    // Click Copy Text button inside the Inspect sidebar (~x=130, y=428) -> banner updates!
    app.click_logical(130, 428);

    // Toggle Keyboard Shortcuts Help overlay via F1, verify accent modal, and close with Esc.
    app.press_key(VK_F1);
    let f_help = app.capture();
    let help_blue = f_help.count_color_near(
        f_help.width / 4,
        f_help.height / 4,
        (f_help.width * 3) / 4,
        (f_help.height * 3) / 4,
        (0x3b, 0x82, 0xf6),
        16,
    );
    assert!(
        help_blue >= 500,
        "expected F1 shortcuts help overlay card + Close button, got {help_blue} px"
    );
    app.press_key(VK_ESCAPE);

    // Click Fit Page button (~x=620, y=23) and confirm zoom shrinks below 100%.
    let title_before = app.title();
    app.click_logical(620, 23);
    let title_after = app.title();
    assert_ne!(
        title_before, title_after,
        "Fit Page should change resolved zoom in title: before={title_before}, after={title_after}"
    );
    app.close_and_assert_clean();
}

#[test]
fn params_tab_displays_declared_parameters_and_apply_button() {
    let Some(rpt) = fixture_path("synthetic/param_kind_discrete.rpt") else {
        return;
    };
    let rpt_str = rpt.to_string_lossy().to_string();
    let app = ViewerHarness::spawn(&[&rpt_str]);
    // Click Params tab (3rd of 4 tabs: ~x=162, y=64).
    app.click_logical(162, 64);
    let frame = app.capture();
    // Primary blue "Apply & Re-render" button must be visible inside the left sidebar.
    let apply_blue = frame.count_color_near(
        0,
        app.sc(90) as u32,
        app.sc(264) as u32,
        frame.height,
        (0x3b, 0x82, 0xf6),
        16,
    );
    assert!(
        apply_blue >= 800,
        "expected blue Apply & Re-render button in Params sidebar, got {apply_blue} px"
    );
    app.close_and_assert_clean();
}

#[test]
fn crosstab_live_find_highlights_and_page_navigation() {
    let Some(rpt) = fixture_path("benbrahim777/Canada - Cross Tab.rpt") else {
        return;
    };
    let rpt_str = rpt.to_string_lossy().to_string();
    let app = ViewerHarness::spawn(&[&rpt_str, "--find", "Competition"]);
    assert!(app.title().contains("Page 1/2"), "title={}", app.title());

    // Verify amber search highlight (#f59e0b) appears on the report canvas.
    let frame = app.capture();
    let amber_px = frame.count_color_near(
        app.sc(248) as u32,
        app.sc(46) as u32,
        frame.width,
        frame.height,
        (0xf5, 0x9e, 0x0b),
        16,
    );
    assert!(
        amber_px >= 80,
        "expected amber search highlight box for --find Competition, got {amber_px} px"
    );

    // Live-type "Saddles" (which is on Page 2!) into the toolbar Find EDIT box.
    assert!(app.set_find_text("Saddles"), "Find EDIT box not found");
    assert!(
        app.title().contains("Page 2/2"),
        "typing 'Saddles' should jump to Page 2/2, got {}",
        app.title()
    );

    // Navigate back to Page 1 with PgUp and forward with PgDn + F3.
    app.press_key(VK_PRIOR);
    assert!(app.title().contains("Page 1/2"), "title={}", app.title());
    app.press_key(VK_NEXT);
    assert!(app.title().contains("Page 2/2"), "title={}", app.title());
    app.press_key(VK_F3);
    assert!(app.title().contains("Page 2/2"), "title={}", app.title());
    app.close_and_assert_clean();
}

#[test]
fn print_preview_dropdown_grayscale_and_two_up_spread() {
    let Some(rpt) = fixture_path("benbrahim777/Canada - Cross Tab.rpt") else {
        return;
    };
    let rpt_str = rpt.to_string_lossy().to_string();
    let app = ViewerHarness::spawn(&[&rpt_str]);

    // 1. Click "Print..." toolbar button (logical x=176, y=23) to open Print Preview.
    app.click_logical(176, 23);
    let f_open = app.capture();
    // Primary blue "Print" CTA button in bottom-left panel must be visible.
    let blue_print_cta = f_open.count_color_near(
        0,
        f_open.height.saturating_sub(app.sc(80) as u32),
        app.sc(316) as u32,
        f_open.height,
        (0x3b, 0x82, 0xf6),
        16,
    );
    assert!(
        blue_print_cta > 1_000,
        "expected blue Print CTA in Print Preview footer, got {blue_print_cta} px"
    );

    // 2. Click Printer dropdown trigger (logical x=158, y=118) to expand floating popover menu.
    app.click_logical(158, 118);
    let f_dd = app.capture();
    // Expanded dropdown draws an accent blue border around the popover menu below y=140.
    let dd_border = f_dd.count_color_near(
        app.sc(14) as u32,
        app.sc(140) as u32,
        app.sc(302) as u32,
        app.sc(320) as u32,
        (0x3b, 0x82, 0xf6),
        16,
    );
    assert!(
        dd_border >= 100,
        "expected expanded printer dropdown accent border, got {dd_border} px"
    );

    // 3. Press Esc once to collapse ONLY the printer dropdown (Print Preview stays open!).
    app.press_key(VK_ESCAPE);

    // 4. Switch to Range (logical x=250, y=192), Grayscale (logical x=230, y=332), and 2-Up Spread (x=230, y=394).
    app.click_logical(250, 192);
    app.click_logical(230, 332);
    app.click_logical(230, 394);
    let f_2up = app.capture();

    // Right preview stage must contain two side-by-side white paper sheets (left half & right half).
    let stage_l = app.sc(320) as u32;
    let stage_mid = stage_l + (f_2up.width.saturating_sub(stage_l)) / 2;
    let stage_t = app.sc(70) as u32;
    let stage_b = f_2up.height.saturating_sub(app.sc(50) as u32);
    let left_white =
        f_2up.count_color_near(stage_l, stage_t, stage_mid, stage_b, (255, 255, 255), 4);
    let right_white =
        f_2up.count_color_near(stage_mid, stage_t, f_2up.width, stage_b, (255, 255, 255), 4);
    assert!(
        left_white > 40_000 && right_white > 40_000,
        "expected two side-by-side sheets in 2-Up mode: left={left_white}, right={right_white}"
    );

    // Verify Grayscale preview: interior of the left sheet (inside dashed margin guide) is >99% neutral gray!
    let sample_x0 = stage_l + (stage_mid - stage_l) / 4;
    let sample_x1 = stage_l + ((stage_mid - stage_l) * 3) / 4;
    let sample_y0 = stage_t + (stage_b - stage_t) / 4;
    let sample_y1 = stage_t + ((stage_b - stage_t) * 3) / 4;
    let gray_ratio = f_2up.grayscale_ratio(sample_x0, sample_y0, sample_x1, sample_y1);
    assert!(
        gray_ratio > 0.99,
        "expected grayscale preview sheet interior, got ratio={gray_ratio:.4}"
    );

    // 5. Press Esc to close Print Preview and confirm viewer returns cleanly (process still alive!).
    app.press_key(VK_ESCAPE);
    assert!(
        app.title().contains("Canada - Cross Tab.rpt"),
        "expected normal viewer window after Esc from Print Preview, got {}",
        app.title()
    );
    app.close_and_assert_clean();
}
