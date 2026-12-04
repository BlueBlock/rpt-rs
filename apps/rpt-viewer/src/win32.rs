//! Modern dark-chrome Win32 desktop report viewer:
//!
//! - Per-Monitor DPI v2 crisp scaling (`SetProcessDpiAwarenessContext`)
//! - Custom-drawn dark toolbar (`Open`, `PDF`, `Print`, page navigation, zoom, `Fit Width` /
//!   `Fit Page`, live inline `Find` input box with match counter + prev/next)
//! - Collapsible left sidebar with 3 tabs:
//!   - **Pages** — cached live GDI-rendered miniature page thumbnails
//!   - **Outline** — Crystal-style Group Tree outline with click-to-jump
//!   - **Inspect** — report metadata, diagnostics list, and live click-to-inspect object panel
//! - Double-buffered GDI viewport with drop-shadowed paper sheet, real scrollbars, drag-to-pan,
//!   hover inspection, amber search highlights, cyan selected-object outline, drag-and-drop `.rpt`
//!   files, and an empty-state welcome screen.

#![cfg(windows)]

use crate::dialogs;
use crate::state::{
    PreviewSpread, PrintPageSelection, PrintPreviewState, SidebarTab, ViewerError, ViewerState,
    ZoomMode,
};
use rpt_render_winprint::{paint_page_to_hdc, render_page_to_rgba, DeviceMetrics, RgbaPage};
use std::collections::HashMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreateFontW, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, DrawTextW, EndPaint, FillRect, GetStockObject,
    InvalidateRect, LineTo, MoveToEx, Rectangle, RestoreDC, RoundRect, SaveDC, SelectObject,
    SetBkColor, SetBkMode, SetTextAlign, SetTextColor, StretchDIBits, UpdateWindow, BITMAPINFO,
    BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET,
    DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_RIGHT,
    DT_SINGLELINE, DT_VCENTER, DT_WORDBREAK, FF_SWISS, FW_NORMAL, FW_SEMIBOLD, HDC, HFONT, HGDIOBJ,
    NULL_BRUSH, OUT_DEFAULT_PRECIS, PAINTSTRUCT, PS_DASH, PS_SOLID, SRCCOPY, TA_LEFT, TA_TOP,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetFocus, GetKeyState, ReleaseCapture, SetCapture, SetFocus, VIRTUAL_KEY, VK_CONTROL, VK_DOWN,
    VK_END, VK_ESCAPE, VK_F1, VK_F3, VK_HOME, VK_LEFT, VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS,
    VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, GetWindowTextLengthW, GetWindowTextW, LoadCursorW,
    MessageBoxW, MoveWindow, PostQuitMessage, RegisterClassExW, SendMessageW, SetForegroundWindow,
    SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, CREATESTRUCTW,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, EN_CHANGE, ES_AUTOHSCROLL, GWLP_USERDATA, HMENU,
    IDC_ARROW, IDC_HAND, MB_ICONERROR, MB_OK, MSG, SB_BOTTOM, SB_HORZ, SB_LINEDOWN, SB_LINEUP,
    SB_PAGEDOWN, SB_PAGEUP, SB_THUMBTRACK, SB_TOP, SB_VERT, SCROLLINFO, SIF_ALL, SM_CXSCREEN,
    SM_CYSCREEN, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER, SW_HIDE, SW_SHOWNORMAL, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_COMMAND, WM_CTLCOLOREDIT, WM_DESTROY, WM_DROPFILES, WM_ERASEBKGND, WM_HSCROLL,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_PAINT,
    WM_SETFONT, WM_SIZE, WM_VSCROLL, WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_CLIPCHILDREN, WS_HSCROLL,
    WS_OVERLAPPEDWINDOW, WS_VISIBLE, WS_VSCROLL,
};

// Modern dark UI color palette (Win32 COLORREF = 0x00BBGGRR).
const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF((r as u32) | ((g as u32) << 8) | ((b as u32) << 16))
}

const C_TOOLBAR_BG: COLORREF = rgb(0x18, 0x1c, 0x24);
const C_SIDEBAR_BG: COLORREF = rgb(0x15, 0x19, 0x21);
const C_CANVAS_BG: COLORREF = rgb(0x0f, 0x12, 0x18);
const C_STATUS_BG: COLORREF = rgb(0x12, 0x15, 0x1c);
const C_BORDER: COLORREF = rgb(0x2a, 0x31, 0x40);
const C_BTN_BG: COLORREF = rgb(0x22, 0x28, 0x36);
const C_BTN_HOVER: COLORREF = rgb(0x2f, 0x38, 0x4c);
const C_ACCENT: COLORREF = rgb(0x3b, 0x82, 0xf6);
const C_ACCENT_DARK: COLORREF = rgb(0x1e, 0x3a, 0x5f);
const C_TEXT: COLORREF = rgb(0xe6, 0xeb, 0xf5);
const C_MUTED: COLORREF = rgb(0x8f, 0x9b, 0xb3);
const C_EDIT_BG: COLORREF = rgb(0x0e, 0x11, 0x17);
const C_PAPER: COLORREF = rgb(0xff, 0xff, 0xff);
const C_SHADOW: COLORREF = rgb(0x06, 0x08, 0x0c);
const C_AMBER: COLORREF = rgb(0xf5, 0x9e, 0x0b);
const C_AMBER_DIM: COLORREF = rgb(0xb4, 0x69, 0x0e);
const C_CYAN: COLORREF = rgb(0x38, 0xbd, 0xf8);

const EDIT_FIND_ID: usize = 1001;
const EDIT_PARAM_ID: usize = 1002;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonId {
    ToggleSidebar,
    Open,
    ExportPdf,
    Print,
    FirstPage,
    PrevPage,
    NextPage,
    LastPage,
    ZoomOut,
    ZoomIn,
    FitWidth,
    FitPage,
    FindPrev,
    FindNext,
    ToggleHelp,
    CloseHelp,
    TabPages,
    TabOutline,
    TabParams,
    TabInspect,
    ParamSelect(usize),
    ParamChoice(usize),
    ParamApply,
    ParamReset,
    CopyInspected,
    WelcomeOpen,
    // Interactive Print Preview overlay controls
    PpPrinterDropdown,
    PpSelectPrinter(usize),
    PpPrinterPrev,
    PpPrinterNext,
    PpPagesAll,
    PpPagesCurrent,
    PpPagesRange,
    PpFromDec,
    PpFromInc,
    PpToDec,
    PpToInc,
    PpCopiesDec,
    PpCopiesInc,
    PpColor,
    PpGrayscale,
    PpOneUp,
    PpTwoUp,
    PpToggleMargins,
    PpFirst,
    PpPrev,
    PpNext,
    PpLast,
    PpSystemDialog,
    PpCancel,
    PpConfirmPrint,
}

#[derive(Debug, Clone)]
struct UiButton {
    id: ButtonId,
    rect: RECT,
    label: String,
    active: bool,
}

/// Cached geometry of the rendered page sheet for mouse hit-testing & scrolling.
#[derive(Debug, Clone, Copy, Default)]
struct SheetGeom {
    valid: bool,
    vp_left: i32,
    vp_top: i32,
    vp_w: i32,
    vp_h: i32,
    sheet_x: i32,
    sheet_y: i32,
    sheet_w: i32,
    sheet_h: i32,
    dpi: u32,
}

struct CachedThumb {
    width: u32,
    height: u32,
    bgra: Vec<u8>,
}

/// Full runtime controller attached to `GWLP_USERDATA`.
struct WindowApp {
    state: ViewerState,
    dpi: u32,
    find_edit: HWND,
    param_edit: HWND,
    edit_bg_brush: windows::Win32::Graphics::Gdi::HBRUSH,
    ui_font: HFONT,
    ui_font_bold: HFONT,
    ui_font_small: HFONT,
    ui_font_title: HFONT,
    buttons: Vec<UiButton>,
    hovered_btn: Option<ButtonId>,
    sheet: SheetGeom,
    /// Clickable sidebar item hitboxes `(rect, page_index, y_twips)` rebuilt on each paint.
    sidebar_hits: Vec<(RECT, usize, i32)>,
    hovered_sidebar_idx: Option<usize>,
    /// Thumbnail cache keyed by `(doc_generation, page_index)`.
    thumbs: HashMap<(u64, usize), CachedThumb>,
    /// Grayscale print-preview cache keyed by `(doc_generation, page_index, preview_dpi)`.
    gray_cache: HashMap<(u64, usize, u32), CachedThumb>,
    /// Drag-to-pan state.
    dragging: bool,
    drag_moved: bool,
    drag_start_x: i32,
    drag_start_y: i32,
    drag_origin_scroll_x: i32,
    drag_origin_scroll_y: i32,
    /// Prevents recursive `EN_CHANGE` when updating the Find box programmatically.
    suppress_find_event: bool,
    /// Prevents recursive `EN_CHANGE` when updating the Parameter box programmatically.
    suppress_param_event: bool,
}

impl WindowApp {
    fn new(state: ViewerState, dpi: u32) -> Self {
        let edit_bg_brush = unsafe { CreateSolidBrush(C_EDIT_BG) };
        let ui_font = make_ui_font(dpi, 13, false);
        let ui_font_bold = make_ui_font(dpi, 13, true);
        let ui_font_small = make_ui_font(dpi, 11, false);
        let ui_font_title = make_ui_font(dpi, 22, true);
        Self {
            state,
            dpi,
            find_edit: HWND::default(),
            param_edit: HWND::default(),
            edit_bg_brush,
            ui_font,
            ui_font_bold,
            ui_font_small,
            ui_font_title,
            buttons: Vec::new(),
            hovered_btn: None,
            sheet: SheetGeom::default(),
            sidebar_hits: Vec::new(),
            hovered_sidebar_idx: None,
            thumbs: HashMap::new(),
            gray_cache: HashMap::new(),
            dragging: false,
            drag_moved: false,
            drag_start_x: 0,
            drag_start_y: 0,
            drag_origin_scroll_x: 0,
            drag_origin_scroll_y: 0,
            suppress_find_event: false,
            suppress_param_event: false,
        }
    }

    fn sc(&self, logical_px: i32) -> i32 {
        ((logical_px as f64 * self.dpi as f64) / 96.0).round() as i32
    }

    fn toolbar_h(&self) -> i32 {
        self.sc(46)
    }

    fn status_h(&self) -> i32 {
        self.sc(26)
    }

    fn sidebar_w(&self) -> i32 {
        if self.state.sidebar_open && self.state.source_path.is_some() {
            self.sc(264)
        } else {
            0
        }
    }

    fn get_or_build_thumb(&mut self, page_index: usize) -> Option<&CachedThumb> {
        let key = (self.state.doc_generation, page_index);
        if !self.thumbs.contains_key(&key) {
            // Keep thumbnail cache bounded to 40 pages to stay light on memory.
            if self.thumbs.len() >= 40 {
                self.thumbs.clear();
            }
            if let Ok(RgbaPage {
                width,
                height,
                rgba,
            }) = render_page_to_rgba(&self.state.doc, page_index, 24)
            {
                let mut bgra = Vec::with_capacity(rgba.len());
                for px in rgba.as_chunks::<4>().0 {
                    bgra.push(px[2]);
                    bgra.push(px[1]);
                    bgra.push(px[0]);
                    bgra.push(255);
                }
                self.thumbs.insert(
                    key,
                    CachedThumb {
                        width,
                        height,
                        bgra,
                    },
                );
            }
        }
        self.thumbs.get(&key)
    }

    fn get_or_build_gray_page(&mut self, page_index: usize, dpi: u32) -> Option<&CachedThumb> {
        let key = (self.state.doc_generation, page_index, dpi);
        if !self.gray_cache.contains_key(&key) {
            if self.gray_cache.len() >= 16 {
                self.gray_cache.clear();
            }
            if let Ok(RgbaPage {
                width,
                height,
                rgba,
            }) = render_page_to_rgba(&self.state.doc, page_index, dpi)
            {
                let mut bgra = Vec::with_capacity(rgba.len());
                for px in rgba.as_chunks::<4>().0 {
                    let y = ((77u32 * px[0] as u32 + 150u32 * px[1] as u32 + 29u32 * px[2] as u32)
                        >> 8) as u8;
                    bgra.push(y);
                    bgra.push(y);
                    bgra.push(y);
                    bgra.push(255);
                }
                self.gray_cache.insert(
                    key,
                    CachedThumb {
                        width,
                        height,
                        bgra,
                    },
                );
            }
        }
        self.gray_cache.get(&key)
    }

    fn layout_chrome(&mut self, cw: i32, ch: i32) {
        self.buttons.clear();
        if self.state.print_preview.is_some() {
            if !self.find_edit.is_invalid() {
                unsafe {
                    let _ = ShowWindow(self.find_edit, SW_HIDE);
                }
            }
            if !self.param_edit.is_invalid() {
                unsafe {
                    let _ = ShowWindow(self.param_edit, SW_HIDE);
                }
            }
            self.layout_print_preview(cw, ch);
            return;
        }
        if self.state.help_open {
            if !self.find_edit.is_invalid() {
                unsafe {
                    let _ = ShowWindow(self.find_edit, SW_HIDE);
                }
            }
            if !self.param_edit.is_invalid() {
                unsafe {
                    let _ = ShowWindow(self.param_edit, SW_HIDE);
                }
            }
            let card_w = self.sc(520);
            let card_h = self.sc(390);
            let cx = cw / 2;
            let cy = ch / 2;
            let btn_w = self.sc(88);
            let btn_h = self.sc(30);
            self.buttons.push(UiButton {
                id: ButtonId::CloseHelp,
                rect: RECT {
                    left: cx + card_w / 2 - self.sc(16) - btn_w,
                    top: cy + card_h / 2 - self.sc(14) - btn_h,
                    right: cx + card_w / 2 - self.sc(16),
                    bottom: cy + card_h / 2 - self.sc(14),
                },
                label: "Close".into(),
                active: true,
            });
            return;
        }
        let tb_h = self.toolbar_h();
        let pad = self.sc(8);
        let btn_h = self.sc(28);
        let btn_y = (tb_h - btn_h) / 2;
        let gap = self.sc(4);
        let sep_gap = self.sc(12);

        let dpi = self.dpi as i32;
        let sc = |px: i32| (px * dpi + 48) / 96;
        let sidebar_active = self.state.sidebar_open && self.state.source_path.is_some();
        let fit_width_active = self.state.zoom_mode == ZoomMode::FitWidth;
        let fit_page_active = self.state.zoom_mode == ZoomMode::FitPage;

        let mut x = pad;
        let push_btn = |buttons: &mut Vec<UiButton>,
                        x: &mut i32,
                        id: ButtonId,
                        w: i32,
                        label: &str,
                        active: bool| {
            let bw = sc(w);
            buttons.push(UiButton {
                id,
                rect: RECT {
                    left: *x,
                    top: btn_y,
                    right: *x + bw,
                    bottom: btn_y + btn_h,
                },
                label: label.to_string(),
                active,
            });
            *x += bw + gap;
        };

        // Left action cluster.
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::ToggleSidebar,
            28,
            "\u{2630}",
            sidebar_active,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::Open,
            56,
            "Open\u{2026}",
            false,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::ExportPdf,
            48,
            "PDF\u{2026}",
            false,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::Print,
            52,
            "Print\u{2026}",
            false,
        );
        x += sep_gap;

        // Navigation cluster.
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::FirstPage,
            26,
            "|<",
            false,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::PrevPage,
            26,
            "<",
            false,
        );
        x += sc(76); // space reserved for "Page X / Y" pill
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::NextPage,
            26,
            ">",
            false,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::LastPage,
            26,
            ">|",
            false,
        );
        x += sep_gap;

        // Zoom cluster.
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::ZoomOut,
            24,
            "\u{2212}",
            false,
        );
        x += sc(44); // space reserved for "100%" readout
        push_btn(&mut self.buttons, &mut x, ButtonId::ZoomIn, 24, "+", false);
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::FitWidth,
            60,
            "Fit Width",
            fit_width_active,
        );
        push_btn(
            &mut self.buttons,
            &mut x,
            ButtonId::FitPage,
            56,
            "Fit Page",
            fit_page_active,
        );

        // Right-aligned Find cluster (Edit control + prev/next + ? help button).
        let nav_w = self.sc(24);
        let edit_w = self.sc(140);
        let right_edge = cw - pad;
        let help_left = right_edge - nav_w;
        let next_left = help_left - gap - nav_w;
        let prev_left = next_left - gap - nav_w;
        let edit_left = prev_left - gap - edit_w;

        self.buttons.push(UiButton {
            id: ButtonId::ToggleHelp,
            rect: RECT {
                left: help_left,
                top: btn_y,
                right: help_left + nav_w,
                bottom: btn_y + btn_h,
            },
            label: "?".into(),
            active: self.state.help_open,
        });

        if edit_left > x + self.sc(12) {
            if !self.find_edit.is_invalid() {
                let edit_h = self.sc(24);
                let edit_y = (tb_h - edit_h) / 2;
                unsafe {
                    let _ = MoveWindow(self.find_edit, edit_left, edit_y, edit_w, edit_h, true);
                    let _ = ShowWindow(self.find_edit, SW_SHOWNORMAL);
                }
            }
            self.buttons.push(UiButton {
                id: ButtonId::FindPrev,
                rect: RECT {
                    left: prev_left,
                    top: btn_y,
                    right: prev_left + nav_w,
                    bottom: btn_y + btn_h,
                },
                label: "\u{25B2}".into(),
                active: false,
            });
            self.buttons.push(UiButton {
                id: ButtonId::FindNext,
                rect: RECT {
                    left: next_left,
                    top: btn_y,
                    right: next_left + nav_w,
                    bottom: btn_y + btn_h,
                },
                label: "\u{25BC}".into(),
                active: false,
            });
        } else if !self.find_edit.is_invalid() {
            unsafe {
                let _ = ShowWindow(self.find_edit, SW_HIDE);
            }
        }

        // Sidebar 4-tab segmented header.
        let sb_w = self.sidebar_w();
        let mut show_param_edit = false;
        if sb_w > 0 {
            let tab_y = tb_h + self.sc(8);
            let tab_h = self.sc(26);
            let tab_pad = self.sc(8);
            let each_w = (sb_w - 2 * tab_pad - 3 * gap) / 4;
            let params_lbl = if self.state.params.is_empty() {
                "Params".to_string()
            } else {
                format!("Params ({})", self.state.params.len())
            };
            let tabs = [
                (ButtonId::TabPages, "Pages", SidebarTab::Pages),
                (ButtonId::TabOutline, "Outline", SidebarTab::Outline),
                (ButtonId::TabParams, params_lbl.as_str(), SidebarTab::Params),
                (ButtonId::TabInspect, "Inspect", SidebarTab::Inspect),
            ];
            for (i, (id, lbl, tab)) in tabs.into_iter().enumerate() {
                let l = tab_pad + i as i32 * (each_w + gap);
                self.buttons.push(UiButton {
                    id,
                    rect: RECT {
                        left: l,
                        top: tab_y,
                        right: l + each_w,
                        bottom: tab_y + tab_h,
                    },
                    label: lbl.into(),
                    active: self.state.sidebar_tab == tab,
                });
            }

            let body_top = tb_h + self.sc(42);
            let vp_bottom = (ch - self.status_h()).max(body_top + 1);
            if self.state.sidebar_tab == SidebarTab::Params && !self.state.params.is_empty() {
                let p_pad = self.sc(10);
                let mut py = body_top + self.sc(10);
                let row_h = self.sc(34);
                let max_rows = self.state.params.len().min(6);
                for idx in 0..max_rows {
                    let p = &self.state.params[idx];
                    self.buttons.push(UiButton {
                        id: ButtonId::ParamSelect(idx),
                        rect: RECT {
                            left: p_pad,
                            top: py,
                            right: sb_w - p_pad,
                            bottom: py + row_h,
                        },
                        label: p.name.clone(),
                        active: self.state.selected_param == Some(idx),
                    });
                    py += row_h + self.sc(4);
                }

                // Inline value editor for the selected parameter.
                py += self.sc(24);
                if !self.param_edit.is_invalid() && py + self.sc(26) < vp_bottom {
                    let edit_h = self.sc(26);
                    unsafe {
                        let _ =
                            MoveWindow(self.param_edit, p_pad, py, sb_w - 2 * p_pad, edit_h, true);
                        let _ = ShowWindow(self.param_edit, SW_SHOWNORMAL);
                    }
                    show_param_edit = true;
                }
                py += self.sc(34);

                // Preset pick-list choices (if any).
                if let Some(sel_idx) = self.state.selected_param {
                    if let Some(p) = self.state.params.get(sel_idx) {
                        if !p.choices.is_empty() {
                            py += self.sc(16);
                            let mut cx = p_pad;
                            let ch_h = self.sc(22);
                            for (ci, choice) in p.choices.iter().take(6).enumerate() {
                                let cw_chip = ((choice.len() as i32) * self.sc(7) + self.sc(16))
                                    .clamp(self.sc(42), sb_w - 2 * p_pad);
                                if cx + cw_chip > sb_w - p_pad {
                                    cx = p_pad;
                                    py += ch_h + self.sc(4);
                                }
                                if py + ch_h + self.sc(42) > vp_bottom {
                                    break;
                                }
                                self.buttons.push(UiButton {
                                    id: ButtonId::ParamChoice(ci),
                                    rect: RECT {
                                        left: cx,
                                        top: py,
                                        right: cx + cw_chip,
                                        bottom: py + ch_h,
                                    },
                                    label: choice.clone(),
                                    active: p.value_text == *choice,
                                });
                                cx += cw_chip + self.sc(4);
                            }
                            py += ch_h + self.sc(10);
                        }
                    }
                }

                // Apply & Re-render + Reset buttons.
                let act_h = self.sc(30);
                let act_y = py.min(vp_bottom - act_h - self.sc(12));
                let reset_w = self.sc(64);
                let apply_w = (sb_w - 2 * p_pad - reset_w - gap).max(self.sc(80));
                self.buttons.push(UiButton {
                    id: ButtonId::ParamApply,
                    rect: RECT {
                        left: p_pad,
                        top: act_y,
                        right: p_pad + apply_w,
                        bottom: act_y + act_h,
                    },
                    label: "Apply & Re-render".into(),
                    active: true,
                });
                self.buttons.push(UiButton {
                    id: ButtonId::ParamReset,
                    rect: RECT {
                        left: p_pad + apply_w + gap,
                        top: act_y,
                        right: sb_w - p_pad,
                        bottom: act_y + act_h,
                    },
                    label: "Reset".into(),
                    active: false,
                });
            } else if self.state.sidebar_tab == SidebarTab::Inspect
                && self.state.selected_copy_text().is_some()
            {
                let p_pad = self.sc(12);
                let btn_y_copy = (body_top + self.sc(368)).min(vp_bottom - self.sc(38));
                self.buttons.push(UiButton {
                    id: ButtonId::CopyInspected,
                    rect: RECT {
                        left: p_pad,
                        top: btn_y_copy,
                        right: sb_w - p_pad,
                        bottom: btn_y_copy + self.sc(28),
                    },
                    label: "Copy Text (Ctrl+C)".into(),
                    active: false,
                });
            }
        }
        if !show_param_edit && !self.param_edit.is_invalid() {
            unsafe {
                let _ = ShowWindow(self.param_edit, SW_HIDE);
            }
        }

        // Welcome screen centered Open button when no report is loaded.
        if self.state.source_path.is_none() {
            let bw = self.sc(184);
            let bh = self.sc(38);
            let vp_top = tb_h;
            let vp_h = (ch - tb_h - self.status_h()).max(1);
            let cx = cw / 2;
            let cy = vp_top + vp_h / 2 + self.sc(32);
            self.buttons.push(UiButton {
                id: ButtonId::WelcomeOpen,
                rect: RECT {
                    left: cx - bw / 2,
                    top: cy - bh / 2,
                    right: cx + bw / 2,
                    bottom: cy + bh / 2,
                },
                label: "Open .rpt Report\u{2026}".into(),
                active: false,
            });
        }
    }

    fn layout_print_preview(&mut self, cw: i32, ch: i32) {
        let Some(pp) = self.state.print_preview.clone() else {
            return;
        };
        let panel_w = self.sc(316);
        let pad = self.sc(16);
        let inner_w = panel_w - 2 * pad;
        let gap = self.sc(6);

        let mut y = self.sc(78);
        y += self.sc(20); // "PRINTER" label

        // Sleek Printer dropdown trigger showing active printer + chevron.
        let dd_h = self.sc(42);
        let dd_top = y;
        let dd_bottom = dd_top + dd_h;
        let selected_label = pp
            .selected_printer_name()
            .unwrap_or_else(|| "Default Windows Printer".to_string());
        self.buttons.push(UiButton {
            id: ButtonId::PpPrinterDropdown,
            rect: RECT {
                left: pad,
                top: dd_top,
                right: panel_w - pad,
                bottom: dd_bottom,
            },
            label: selected_label,
            active: pp.printer_dropdown_open,
        });
        y = dd_bottom + self.sc(18);

        // PAGES segmented control: All | Current | Range.
        y += self.sc(20); // section header
        let seg_h = self.sc(28);
        let seg3_w = (inner_w - 2 * gap) / 3;
        let page_modes = [
            (
                ButtonId::PpPagesAll,
                "All",
                matches!(pp.selection, PrintPageSelection::All),
            ),
            (
                ButtonId::PpPagesCurrent,
                "Current",
                matches!(pp.selection, PrintPageSelection::Current),
            ),
            (
                ButtonId::PpPagesRange,
                "Range",
                matches!(pp.selection, PrintPageSelection::Range { .. }),
            ),
        ];
        for (i, (id, lbl, active)) in page_modes.into_iter().enumerate() {
            let l = pad + i as i32 * (seg3_w + gap);
            self.buttons.push(UiButton {
                id,
                rect: RECT {
                    left: l,
                    top: y,
                    right: l + seg3_w,
                    bottom: y + seg_h,
                },
                label: lbl.into(),
                active,
            });
        }
        y += seg_h + self.sc(8);

        // Custom range From / To steppers when Range is selected.
        if matches!(pp.selection, PrintPageSelection::Range { .. }) {
            let st_w = self.sc(26);
            let st_h = self.sc(26);
            let from_dec_l = pad + self.sc(38);
            let from_inc_l = from_dec_l + st_w + self.sc(32);
            let to_dec_l = pad + inner_w / 2 + self.sc(28);
            let to_inc_l = to_dec_l + st_w + self.sc(32);
            for (id, left, lbl) in [
                (ButtonId::PpFromDec, from_dec_l, "\u{2212}"),
                (ButtonId::PpFromInc, from_inc_l, "+"),
                (ButtonId::PpToDec, to_dec_l, "\u{2212}"),
                (ButtonId::PpToInc, to_inc_l, "+"),
            ] {
                self.buttons.push(UiButton {
                    id,
                    rect: RECT {
                        left,
                        top: y,
                        right: left + st_w,
                        bottom: y + st_h,
                    },
                    label: lbl.into(),
                    active: false,
                });
            }
            y += st_h + self.sc(10);
        }

        // COPIES row (label on left, [-] N [+] on right).
        y += self.sc(6);
        let st_w = self.sc(28);
        let st_h = self.sc(26);
        let copies_inc_l = panel_w - pad - st_w;
        let copies_dec_l = copies_inc_l - self.sc(40) - st_w;
        self.buttons.push(UiButton {
            id: ButtonId::PpCopiesDec,
            rect: RECT {
                left: copies_dec_l,
                top: y,
                right: copies_dec_l + st_w,
                bottom: y + st_h,
            },
            label: "\u{2212}".into(),
            active: false,
        });
        self.buttons.push(UiButton {
            id: ButtonId::PpCopiesInc,
            rect: RECT {
                left: copies_inc_l,
                top: y,
                right: copies_inc_l + st_w,
                bottom: y + st_h,
            },
            label: "+".into(),
            active: false,
        });
        y += st_h + self.sc(16);

        // COLOR MODE: Color | Grayscale.
        y += self.sc(20);
        let seg2_w = (inner_w - gap) / 2;
        self.buttons.push(UiButton {
            id: ButtonId::PpColor,
            rect: RECT {
                left: pad,
                top: y,
                right: pad + seg2_w,
                bottom: y + seg_h,
            },
            label: "Color".into(),
            active: !pp.grayscale,
        });
        self.buttons.push(UiButton {
            id: ButtonId::PpGrayscale,
            rect: RECT {
                left: pad + seg2_w + gap,
                top: y,
                right: pad + 2 * seg2_w + gap,
                bottom: y + seg_h,
            },
            label: "Grayscale".into(),
            active: pp.grayscale,
        });
        y += seg_h + self.sc(14);

        // PREVIEW LAYOUT & GUIDES: 1-Up | 2-Up + Show Printable Margins toggle.
        y += self.sc(20);
        self.buttons.push(UiButton {
            id: ButtonId::PpOneUp,
            rect: RECT {
                left: pad,
                top: y,
                right: pad + seg2_w,
                bottom: y + seg_h,
            },
            label: "1-Up Sheet".into(),
            active: pp.spread == PreviewSpread::OneUp,
        });
        self.buttons.push(UiButton {
            id: ButtonId::PpTwoUp,
            rect: RECT {
                left: pad + seg2_w + gap,
                top: y,
                right: pad + 2 * seg2_w + gap,
                bottom: y + seg_h,
            },
            label: "2-Up Spread".into(),
            active: pp.spread == PreviewSpread::TwoUp,
        });
        y += seg_h + self.sc(8);

        self.buttons.push(UiButton {
            id: ButtonId::PpToggleMargins,
            rect: RECT {
                left: pad,
                top: y,
                right: panel_w - pad,
                bottom: y + seg_h,
            },
            label: if pp.show_margins {
                "\u{2713} Show Printable Margins".into()
            } else {
                "Show Printable Margins".into()
            },
            active: pp.show_margins,
        });

        // Bottom sticky action footer inside left panel.
        let footer_top = (ch - self.sc(104)).max(y + seg_h + self.sc(16));
        let sys_h = self.sc(28);
        self.buttons.push(UiButton {
            id: ButtonId::PpSystemDialog,
            rect: RECT {
                left: pad,
                top: footer_top + self.sc(12),
                right: panel_w - pad,
                bottom: footer_top + self.sc(12) + sys_h,
            },
            label: "Windows Driver Dialog\u{2026}".into(),
            active: false,
        });

        let cta_y = footer_top + self.sc(12) + sys_h + self.sc(10);
        let cta_h = self.sc(36);
        let cancel_w = (inner_w * 38) / 100;
        self.buttons.push(UiButton {
            id: ButtonId::PpCancel,
            rect: RECT {
                left: pad,
                top: cta_y,
                right: pad + cancel_w,
                bottom: cta_y + cta_h,
            },
            label: "Cancel".into(),
            active: false,
        });
        self.buttons.push(UiButton {
            id: ButtonId::PpConfirmPrint,
            rect: RECT {
                left: pad + cancel_w + gap,
                top: cta_y,
                right: panel_w - pad,
                bottom: cta_y + cta_h,
            },
            label: "Print".into(),
            active: true,
        });

        // Top preview navigation bar centered over the right live preview stage.
        let stage_w = (cw - panel_w).max(1);
        let bar_h = self.sc(46);
        let btn_h = self.sc(28);
        let btn_y = (bar_h - btn_h) / 2;
        let nav_w = self.sc(28);
        let readout_w = self.sc(126);
        let total_nav_w = 4 * nav_w + 4 * gap + readout_w;
        let mut nx = panel_w + (stage_w - total_nav_w) / 2;
        for (id, lbl) in [(ButtonId::PpFirst, "|<"), (ButtonId::PpPrev, "<")] {
            self.buttons.push(UiButton {
                id,
                rect: RECT {
                    left: nx,
                    top: btn_y,
                    right: nx + nav_w,
                    bottom: btn_y + btn_h,
                },
                label: lbl.into(),
                active: false,
            });
            nx += nav_w + gap;
        }
        nx += readout_w + gap;
        for (id, lbl) in [(ButtonId::PpNext, ">"), (ButtonId::PpLast, ">|")] {
            self.buttons.push(UiButton {
                id,
                rect: RECT {
                    left: nx,
                    top: btn_y,
                    right: nx + nav_w,
                    bottom: btn_y + btn_h,
                },
                label: lbl.into(),
                active: false,
            });
            nx += nav_w + gap;
        }

        // Floating printer dropdown menu items pushed LAST so hit-testing prioritizes them.
        if pp.printer_dropdown_open && !pp.printers.is_empty() {
            let item_h = self.sc(38);
            let menu_pad = self.sc(4);
            let max_visible = 6usize;
            let visible = pp.printers.len().min(max_visible);
            let mut my = dd_bottom + self.sc(4) + menu_pad;
            for slot in 0..visible {
                let idx = pp.printer_scroll + slot;
                if let Some(printer) = pp.printers.get(idx) {
                    self.buttons.push(UiButton {
                        id: ButtonId::PpSelectPrinter(idx),
                        rect: RECT {
                            left: pad + menu_pad,
                            top: my,
                            right: panel_w - pad - menu_pad,
                            bottom: my + item_h,
                        },
                        label: printer.name.clone(),
                        active: idx == pp.selected_printer,
                    });
                }
                my += item_h + self.sc(2);
            }
            if pp.printers.len() > max_visible {
                let nav_h = self.sc(22);
                let half_w = (inner_w - 2 * menu_pad - gap) / 2;
                self.buttons.push(UiButton {
                    id: ButtonId::PpPrinterPrev,
                    rect: RECT {
                        left: pad + menu_pad,
                        top: my + self.sc(2),
                        right: pad + menu_pad + half_w,
                        bottom: my + self.sc(2) + nav_h,
                    },
                    label: "\u{25B2} Prev".into(),
                    active: false,
                });
                self.buttons.push(UiButton {
                    id: ButtonId::PpPrinterNext,
                    rect: RECT {
                        left: pad + menu_pad + half_w + gap,
                        top: my + self.sc(2),
                        right: panel_w - pad - menu_pad,
                        bottom: my + self.sc(2) + nav_h,
                    },
                    label: "Next \u{25BC}".into(),
                    active: false,
                });
            }
        }
    }

    fn hit_button(&self, x: i32, y: i32) -> Option<ButtonId> {
        self.buttons.iter().rev().find_map(|b| {
            (x >= b.rect.left && x < b.rect.right && y >= b.rect.top && y < b.rect.bottom)
                .then_some(b.id)
        })
    }

    fn client_to_page_twips(&self, x: i32, y: i32) -> Option<(i32, i32)> {
        if !self.sheet.valid || self.sheet.dpi == 0 {
            return None;
        }
        if x < self.sheet.sheet_x
            || x >= self.sheet.sheet_x + self.sheet.sheet_w
            || y < self.sheet.sheet_y
            || y >= self.sheet.sheet_y + self.sheet.sheet_h
        {
            return None;
        }
        let page = self.state.doc.pages.get(self.state.page_index)?;
        let phys_x_tw =
            ((x - self.sheet.sheet_x) as f64 * 1440.0 / self.sheet.dpi as f64).round() as i32;
        let phys_y_tw =
            ((y - self.sheet.sheet_y) as f64 * 1440.0 / self.sheet.dpi as f64).round() as i32;
        Some((phys_x_tw - page.origin.x.0, phys_y_tw - page.origin.y.0))
    }

    fn sync_scrollbars(&mut self, hwnd: HWND) {
        if !self.sheet.valid {
            let empty = SCROLLINFO {
                cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
                fMask: SIF_ALL,
                nMin: 0,
                nMax: 0,
                nPage: 1,
                nPos: 0,
                nTrackPos: 0,
            };
            unsafe {
                SetScrollInfo(hwnd, SB_VERT, &empty, true);
                SetScrollInfo(hwnd, SB_HORZ, &empty, true);
            }
            return;
        }
        let margin = self.sc(24);
        let max_y = (self.sheet.sheet_h + 2 * margin - self.sheet.vp_h).max(0);
        let max_x = (self.sheet.sheet_w + 2 * margin - self.sheet.vp_w).max(0);
        self.state.scroll_y = self.state.scroll_y.clamp(0, max_y);
        self.state.scroll_x = self.state.scroll_x.clamp(0, max_x);

        let v_info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            nMin: 0,
            nMax: (self.sheet.sheet_h + 2 * margin).max(1),
            nPage: self.sheet.vp_h.max(1) as u32,
            nPos: self.state.scroll_y,
            nTrackPos: 0,
        };
        let h_info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_ALL,
            nMin: 0,
            nMax: (self.sheet.sheet_w + 2 * margin).max(1),
            nPage: self.sheet.vp_w.max(1) as u32,
            nPos: self.state.scroll_x,
            nTrackPos: 0,
        };
        unsafe {
            SetScrollInfo(hwnd, SB_VERT, &v_info, true);
            SetScrollInfo(hwnd, SB_HORZ, &h_info, true);
        }
    }
}

impl Drop for WindowApp {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.edit_bg_brush.0));
            let _ = DeleteObject(HGDIOBJ(self.ui_font.0));
            let _ = DeleteObject(HGDIOBJ(self.ui_font_bold.0));
            let _ = DeleteObject(HGDIOBJ(self.ui_font_small.0));
            let _ = DeleteObject(HGDIOBJ(self.ui_font_title.0));
        }
    }
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn make_ui_font(dpi: u32, px_at_96: i32, bold: bool) -> HFONT {
    let h = -((px_at_96 as f64 * dpi as f64) / 96.0).round() as i32;
    let face = to_wide_null("Segoe UI");
    unsafe {
        CreateFontW(
            h,
            0,
            0,
            0,
            if bold { FW_SEMIBOLD.0 } else { FW_NORMAL.0 } as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
            PCWSTR(face.as_ptr()),
        )
    }
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

fn lo_i16(lparam: LPARAM) -> i32 {
    (lparam.0 as i16) as i32
}

fn hi_i16(lparam: LPARAM) -> i32 {
    ((lparam.0 >> 16) as i16) as i32
}

/// Launch the interactive Win32 report viewer window and run its message loop until closed.
///
/// # Errors
///
/// Returns [`ViewerError::Window`] if the Win32 window class cannot be registered or created.
pub fn run_window(state: ViewerState) -> Result<(), ViewerError> {
    // Enable Per-Monitor DPI v2 before creating any window so fonts & chrome stay razor-sharp.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }

    let hmodule = unsafe { GetModuleHandleW(None) }
        .map_err(|e| ViewerError::Window(format!("GetModuleHandleW failed: {e}")))?;
    let hinstance = HINSTANCE(hmodule.0);

    let class_name = to_wide_null("RptRsDesktopViewerWindow");
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        lpszClassName: PCWSTR(class_name.as_ptr()),
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&wc) } == 0 {
        return Err(ViewerError::Window("RegisterClassExW failed".into()));
    }

    let initial_title = to_wide_null(&state.window_title());
    let initial_query = state.search_query.clone();
    let app = Box::new(WindowApp::new(state, 96));
    let raw_ptr = Box::into_raw(app);

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(initial_title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            880,
            None,
            None,
            Some(hinstance),
            Some(raw_ptr.cast()),
        )
    };
    let Ok(hwnd) = hwnd else {
        unsafe {
            drop(Box::from_raw(raw_ptr));
        }
        return Err(ViewerError::Window("CreateWindowExW failed".into()));
    };

    // Opt into native Windows 11/10 dark title bar to match the dark viewer chrome.
    let dark_mode: i32 = 1;
    unsafe {
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            std::ptr::from_ref(&dark_mode).cast(),
            std::mem::size_of::<i32>() as u32,
        );
    }

    // Enable drag-and-drop `.rpt` files directly onto the window.
    unsafe {
        DragAcceptFiles(hwnd, true);
    }

    // Create the inline Find `EDIT` control inside the toolbar and apply real monitor DPI.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowApp;
    if let Some(app) = unsafe { ptr.as_mut() } {
        let win_dpi = unsafe { GetDpiForWindow(hwnd) };
        if win_dpi >= 72 && win_dpi != app.dpi {
            app.dpi = win_dpi;
            unsafe {
                let _ = DeleteObject(HGDIOBJ(app.ui_font.0));
                let _ = DeleteObject(HGDIOBJ(app.ui_font_bold.0));
                let _ = DeleteObject(HGDIOBJ(app.ui_font_small.0));
                let _ = DeleteObject(HGDIOBJ(app.ui_font_title.0));
            }
            app.ui_font = make_ui_font(win_dpi, 13, false);
            app.ui_font_bold = make_ui_font(win_dpi, 13, true);
            app.ui_font_small = make_ui_font(win_dpi, 11, false);
            app.ui_font_title = make_ui_font(win_dpi, 22, true);

            // Resize window for HiDPI monitors so toolbar + sidebar + paper fit comfortably.
            let scr_w = unsafe { GetSystemMetrics(SM_CXSCREEN) }.max(800);
            let scr_h = unsafe { GetSystemMetrics(SM_CYSCREEN) }.max(600);
            let target_w = ((1320 * win_dpi as i32) / 96).min(scr_w - 80);
            let target_h = ((880 * win_dpi as i32) / 96).min(scr_h - 80);
            unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    None,
                    0,
                    0,
                    target_w,
                    target_h,
                    SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                );
            }
        }
        app.suppress_find_event = true;
        let edit_cls = to_wide_null("EDIT");
        let init_text = to_wide_null(initial_query.as_deref().unwrap_or(""));
        if let Ok(edit_hwnd) = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(edit_cls.as_ptr()),
                PCWSTR(init_text.as_ptr()),
                WINDOW_STYLE(WS_CHILD.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32),
                0,
                0,
                140,
                24,
                Some(hwnd),
                Some(HMENU(EDIT_FIND_ID as *mut _)),
                Some(hinstance),
                None,
            )
        } {
            app.find_edit = edit_hwnd;
            let cue = to_wide_null("Find in report\u{2026}");
            const EM_SETCUEBANNER: u32 = 0x1501;
            unsafe {
                SendMessageW(
                    edit_hwnd,
                    WM_SETFONT,
                    Some(WPARAM(app.ui_font.0 as usize)),
                    Some(LPARAM(1)),
                );
                SendMessageW(
                    edit_hwnd,
                    EM_SETCUEBANNER,
                    Some(WPARAM(1)),
                    Some(LPARAM(cue.as_ptr() as isize)),
                );
            }
        }
        app.suppress_find_event = false;

        // Create the inline parameter editor `EDIT` control (shown when Params tab is active).
        app.suppress_param_event = true;
        let param_init = app
            .state
            .selected_param
            .and_then(|i| app.state.params.get(i))
            .map(|p| p.value_text.as_str())
            .unwrap_or("");
        let param_init_w = to_wide_null(param_init);
        if let Ok(p_hwnd) = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(edit_cls.as_ptr()),
                PCWSTR(param_init_w.as_ptr()),
                WINDOW_STYLE(WS_CHILD.0 | WS_BORDER.0 | ES_AUTOHSCROLL as u32),
                0,
                0,
                200,
                26,
                Some(hwnd),
                Some(HMENU(EDIT_PARAM_ID as *mut _)),
                Some(hinstance),
                None,
            )
        } {
            app.param_edit = p_hwnd;
            let cue = to_wide_null("Enter parameter value\u{2026}");
            const EM_SETCUEBANNER: u32 = 0x1501;
            unsafe {
                SendMessageW(
                    p_hwnd,
                    WM_SETFONT,
                    Some(WPARAM(app.ui_font.0 as usize)),
                    Some(LPARAM(1)),
                );
                SendMessageW(
                    p_hwnd,
                    EM_SETCUEBANNER,
                    Some(WPARAM(1)),
                    Some(LPARAM(cue.as_ptr() as isize)),
                );
            }
        }
        app.suppress_param_event = false;

        let mut cr = RECT::default();
        unsafe {
            let _ = GetClientRect(hwnd, &mut cr);
        }
        app.layout_chrome(cr.right - cr.left, cr.bottom - cr.top);
    }

    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        // Intercept Enter/Esc when typing in the Find box.
        if msg.message == WM_KEYDOWN {
            if let Some(app) =
                unsafe { (GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WindowApp).as_mut() }
            {
                let focused = unsafe { GetFocus() };
                if focused == app.find_edit {
                    let vk = VIRTUAL_KEY(msg.wParam.0 as u16);
                    if vk == VK_RETURN {
                        if is_key_down(VK_SHIFT) {
                            app.state.prev_match();
                        } else {
                            app.state.next_match();
                        }
                        refresh_window(hwnd, app);
                        continue;
                    } else if vk == VK_ESCAPE {
                        let _ = unsafe { SetFocus(Some(hwnd)) };
                        continue;
                    }
                } else if focused == app.param_edit {
                    let vk = VIRTUAL_KEY(msg.wParam.0 as u16);
                    if vk == VK_RETURN {
                        if app.state.apply_parameters() {
                            app.thumbs.clear();
                            app.gray_cache.clear();
                            refresh_window(hwnd, app);
                        }
                        let _ = unsafe { SetFocus(Some(hwnd)) };
                        continue;
                    } else if vk == VK_ESCAPE {
                        let _ = unsafe { SetFocus(Some(hwnd)) };
                        continue;
                    }
                }
            }
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowApp;
    if !ptr.is_null() {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
    }
    Ok(())
}

fn sync_param_edit(app: &mut WindowApp) {
    if app.param_edit.is_invalid() {
        return;
    }
    let val = app
        .state
        .selected_param
        .and_then(|i| app.state.params.get(i))
        .map(|p| p.value_text.as_str())
        .unwrap_or("");
    let w = to_wide_null(val);
    app.suppress_param_event = true;
    unsafe {
        let _ = SetWindowTextW(app.param_edit, PCWSTR(w.as_ptr()));
    }
    app.suppress_param_event = false;
}

fn trigger_copy_inspected(hwnd: HWND, app: &mut WindowApp) {
    if let Some(text) = app.state.selected_copy_text().map(ToOwned::to_owned) {
        if dialogs::copy_text_to_clipboard(hwnd, &text) {
            let preview: String = text.chars().take(36).collect();
            app.state.status_banner = Some(format!("Copied \"{preview}\" to clipboard"));
            refresh_window(hwnd, app);
        }
    }
}

fn refresh_window(hwnd: HWND, app: &mut WindowApp) {
    let mut cr = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut cr);
    }
    let cw = (cr.right - cr.left).max(1);
    let ch = (cr.bottom - cr.top).max(1);
    app.layout_chrome(cw, ch);
    let title = to_wide_null(&app.state.window_title());
    unsafe {
        let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
        let _ = InvalidateRect(Some(hwnd), None, false);
    }
}

fn show_error_box(hwnd: HWND, caption: &str, text: &str) {
    let cap = to_wide_null(caption);
    let msg = to_wide_null(text);
    unsafe {
        let _ = MessageBoxW(
            Some(hwnd),
            PCWSTR(msg.as_ptr()),
            PCWSTR(cap.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

fn trigger_open(hwnd: HWND, app: &mut WindowApp) {
    if let Some(path) = dialogs::open_rpt_dialog(hwnd) {
        if let Err(e) = app.state.load_file(&path) {
            show_error_box(hwnd, "Open Report Error", &e.to_string());
        } else {
            app.thumbs.clear();
            app.gray_cache.clear();
            app.suppress_find_event = true;
            let empty = to_wide_null("");
            if !app.find_edit.is_invalid() {
                let _ = unsafe { SetWindowTextW(app.find_edit, PCWSTR(empty.as_ptr())) };
            }
            app.suppress_find_event = false;
            sync_param_edit(app);
        }
        refresh_window(hwnd, app);
    }
}

fn trigger_export_pdf(hwnd: HWND, app: &mut WindowApp) {
    if app.state.source_path.is_none() {
        return;
    }
    let suggested = app.state.default_pdf_path();
    if let Some(dest) = dialogs::save_pdf_dialog(hwnd, &suggested) {
        if let Err(e) = app.state.export_pdf(&dest) {
            show_error_box(hwnd, "Export PDF Error", &e.to_string());
        }
        refresh_window(hwnd, app);
    }
}

fn trigger_print(hwnd: HWND, app: &mut WindowApp) {
    if app.state.source_path.is_none() || app.state.page_count() == 0 {
        return;
    }
    app.state.print_preview = Some(PrintPreviewState::open(
        app.state.page_count(),
        app.state.page_index,
        app.state.printer.as_deref(),
    ));
    app.hovered_btn = None;
    app.hovered_sidebar_idx = None;
    refresh_window(hwnd, app);
}

fn trigger_confirm_print(hwnd: HWND, app: &mut WindowApp) {
    let Some(pp) = app.state.print_preview.clone() else {
        return;
    };
    match app
        .state
        .print_document(pp.selected_printer_name(), pp.copies, pp.page_range())
    {
        Ok(_) => {
            app.state.print_preview = None;
            refresh_window(hwnd, app);
        }
        Err(e) => {
            show_error_box(hwnd, "Print Error", &e.to_string());
        }
    }
}

fn trigger_system_print_dialog(hwnd: HWND, app: &mut WindowApp) {
    if app.state.source_path.is_none() || app.state.page_count() == 0 {
        return;
    }
    if let Some(choice) = dialogs::print_dialog(hwnd, app.state.page_count()) {
        if let Err(e) =
            app.state
                .print_document(choice.printer_name, choice.copies, choice.page_range)
        {
            show_error_box(hwnd, "Print Error", &e.to_string());
        } else {
            app.state.print_preview = None;
        }
        refresh_window(hwnd, app);
    }
}

fn handle_button_click(hwnd: HWND, app: &mut WindowApp, id: ButtonId) {
    match id {
        ButtonId::ToggleSidebar => {
            app.state.sidebar_open = !app.state.sidebar_open;
            refresh_window(hwnd, app);
        }
        ButtonId::Open | ButtonId::WelcomeOpen => trigger_open(hwnd, app),
        ButtonId::ExportPdf => trigger_export_pdf(hwnd, app),
        ButtonId::Print => trigger_print(hwnd, app),
        ButtonId::FirstPage => {
            app.state.first_page();
            refresh_window(hwnd, app);
        }
        ButtonId::PrevPage => {
            app.state.prev_page();
            refresh_window(hwnd, app);
        }
        ButtonId::NextPage => {
            app.state.next_page();
            refresh_window(hwnd, app);
        }
        ButtonId::LastPage => {
            app.state.last_page();
            refresh_window(hwnd, app);
        }
        ButtonId::ZoomOut => {
            app.state.zoom_out();
            refresh_window(hwnd, app);
        }
        ButtonId::ZoomIn => {
            app.state.zoom_in();
            refresh_window(hwnd, app);
        }
        ButtonId::FitWidth => {
            app.state.set_fit_width();
            refresh_window(hwnd, app);
        }
        ButtonId::FitPage => {
            app.state.set_fit_page();
            refresh_window(hwnd, app);
        }
        ButtonId::FindPrev => {
            app.state.prev_match();
            refresh_window(hwnd, app);
        }
        ButtonId::FindNext => {
            app.state.next_match();
            refresh_window(hwnd, app);
        }
        ButtonId::ToggleHelp => {
            app.state.help_open = !app.state.help_open;
            refresh_window(hwnd, app);
        }
        ButtonId::CloseHelp => {
            app.state.help_open = false;
            refresh_window(hwnd, app);
        }
        ButtonId::TabPages => {
            app.state.sidebar_tab = SidebarTab::Pages;
            app.state.sidebar_scroll = 0;
            refresh_window(hwnd, app);
        }
        ButtonId::TabOutline => {
            app.state.sidebar_tab = SidebarTab::Outline;
            app.state.sidebar_scroll = 0;
            refresh_window(hwnd, app);
        }
        ButtonId::TabParams => {
            app.state.sidebar_tab = SidebarTab::Params;
            app.state.sidebar_scroll = 0;
            sync_param_edit(app);
            refresh_window(hwnd, app);
        }
        ButtonId::TabInspect => {
            app.state.sidebar_tab = SidebarTab::Inspect;
            app.state.sidebar_scroll = 0;
            refresh_window(hwnd, app);
        }
        ButtonId::ParamSelect(idx) => {
            if idx < app.state.params.len() {
                app.state.selected_param = Some(idx);
                sync_param_edit(app);
                refresh_window(hwnd, app);
                if !app.param_edit.is_invalid() {
                    let _ = unsafe { SetFocus(Some(app.param_edit)) };
                }
            }
        }
        ButtonId::ParamChoice(ci) => {
            if let Some(sel) = app.state.selected_param {
                if let Some(choice) = app
                    .state
                    .params
                    .get(sel)
                    .and_then(|p| p.choices.get(ci))
                    .cloned()
                {
                    app.state.set_param_value(sel, choice);
                    sync_param_edit(app);
                    refresh_window(hwnd, app);
                }
            }
        }
        ButtonId::ParamApply => {
            if app.state.apply_parameters() {
                app.thumbs.clear();
                app.gray_cache.clear();
                refresh_window(hwnd, app);
            }
        }
        ButtonId::ParamReset => {
            if app.state.reset_parameters() {
                app.thumbs.clear();
                app.gray_cache.clear();
                sync_param_edit(app);
                refresh_window(hwnd, app);
            }
        }
        ButtonId::CopyInspected => trigger_copy_inspected(hwnd, app),
        ButtonId::PpPrinterDropdown => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.toggle_printer_dropdown();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpSelectPrinter(idx) => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.select_printer(idx);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPrinterPrev => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.printer_scroll = pp.printer_scroll.saturating_sub(1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPrinterNext => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                if pp.printer_scroll + 6 < pp.printers.len() {
                    pp.printer_scroll += 1;
                }
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPagesAll => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.set_selection(PrintPageSelection::All);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPagesCurrent => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.set_selection(PrintPageSelection::Current);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPagesRange => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                let total = pp.total_pages;
                if !matches!(pp.selection, PrintPageSelection::Range { .. }) {
                    pp.set_selection(PrintPageSelection::Range { from: 1, to: total });
                }
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpFromDec => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_from(-1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpFromInc => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_from(1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpToDec => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_to(-1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpToInc => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_to(1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpCopiesDec => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_copies(-1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpCopiesInc => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.adjust_copies(1);
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpColor => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.grayscale = false;
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpGrayscale => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.grayscale = true;
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpOneUp => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.spread = PreviewSpread::OneUp;
                pp.clamp_preview_pos();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpTwoUp => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.spread = PreviewSpread::TwoUp;
                pp.clamp_preview_pos();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpToggleMargins => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.show_margins = !pp.show_margins;
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpFirst => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.preview_pos = 0;
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpPrev => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.step_prev();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpNext => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                pp.step_next();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpLast => {
            if let Some(pp) = app.state.print_preview.as_mut() {
                let len = pp.selected_page_indices().len();
                pp.preview_pos = len.saturating_sub(1);
                pp.clamp_preview_pos();
            }
            refresh_window(hwnd, app);
        }
        ButtonId::PpSystemDialog => trigger_system_print_dialog(hwnd, app),
        ButtonId::PpCancel => {
            app.state.print_preview = None;
            refresh_window(hwnd, app);
        }
        ButtonId::PpConfirmPrint => trigger_confirm_print(hwnd, app),
    }
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const CREATESTRUCTW;
        if let Some(cs) = unsafe { cs.as_ref() } {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let app_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowApp;
    let Some(app) = (unsafe { app_ptr.as_mut() }) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_CTLCOLOREDIT => {
            let edit_hdc = HDC(wparam.0 as *mut _);
            unsafe {
                let _ = SetTextColor(edit_hdc, C_TEXT);
                let _ = SetBkColor(edit_hdc, C_EDIT_BG);
            }
            LRESULT(app.edit_bg_brush.0 as isize)
        }
        WM_SIZE => {
            let cw = lo_i16(lparam).max(1);
            let ch = hi_i16(lparam).max(1);
            app.layout_chrome(cw, ch);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            let ctrl_id = wparam.0 & 0xFFFF;
            let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
            if ctrl_id == EDIT_FIND_ID && code == EN_CHANGE && !app.suppress_find_event {
                let len = unsafe { GetWindowTextLengthW(app.find_edit) }.max(0) as usize;
                let mut buf = vec![0u16; len + 1];
                let got = unsafe { GetWindowTextW(app.find_edit, &mut buf) } as usize;
                let query = String::from_utf16_lossy(&buf[..got.min(len)]);
                app.state.search(&query);
                refresh_window(hwnd, app);
            } else if ctrl_id == EDIT_PARAM_ID && code == EN_CHANGE && !app.suppress_param_event {
                if let Some(idx) = app.state.selected_param {
                    let len = unsafe { GetWindowTextLengthW(app.param_edit) }.max(0) as usize;
                    let mut buf = vec![0u16; len + 1];
                    let got = unsafe { GetWindowTextW(app.param_edit, &mut buf) } as usize;
                    let val = String::from_utf16_lossy(&buf[..got.min(len)]);
                    app.state.set_param_value(idx, val);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
            }
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let mut path_buf = vec![0u16; 1024];
            let len = unsafe { DragQueryFileW(hdrop, 0, Some(&mut path_buf)) } as usize;
            unsafe { DragFinish(hdrop) };
            if len > 0 {
                let path = std::path::PathBuf::from(String::from_utf16_lossy(&path_buf[..len]));
                if let Err(e) = app.state.load_file(&path) {
                    show_error_box(hwnd, "Open Dropped Report Error", &e.to_string());
                } else {
                    app.thumbs.clear();
                }
                refresh_window(hwnd, app);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            paint_all(hwnd, app);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            if app.dragging {
                let dx = x - app.drag_start_x;
                let dy = y - app.drag_start_y;
                if dx.abs() > 4 || dy.abs() > 4 {
                    app.drag_moved = true;
                }
                if app.drag_moved {
                    app.state.scroll_x = (app.drag_origin_scroll_x - dx).max(0);
                    app.state.scroll_y = (app.drag_origin_scroll_y - dy).max(0);
                    app.sync_scrollbars(hwnd);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                return LRESULT(0);
            }

            let new_btn = app.hit_button(x, y);
            if app.state.print_preview.is_some() {
                let cursor_id = if new_btn.is_some() {
                    IDC_HAND
                } else {
                    IDC_ARROW
                };
                if let Ok(cur) = unsafe { LoadCursorW(None, cursor_id) } {
                    unsafe {
                        windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(cur));
                    }
                }
                if new_btn != app.hovered_btn {
                    app.hovered_btn = new_btn;
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                return LRESULT(0);
            }
            let new_sb = app
                .sidebar_hits
                .iter()
                .position(|(r, ..)| x >= r.left && x < r.right && y >= r.top && y < r.bottom);
            let new_hover = app
                .client_to_page_twips(x, y)
                .and_then(|(tx, ty)| app.state.hover_at(tx, ty));

            let cursor_id = if new_btn.is_some() || new_sb.is_some() {
                IDC_HAND
            } else {
                IDC_ARROW
            };
            if let Ok(cur) = unsafe { LoadCursorW(None, cursor_id) } {
                unsafe {
                    windows::Win32::UI::WindowsAndMessaging::SetCursor(Some(cur));
                }
            }

            let changed = new_btn != app.hovered_btn
                || new_sb != app.hovered_sidebar_idx
                || new_hover != app.state.hover_summary;
            app.hovered_btn = new_btn;
            app.hovered_sidebar_idx = new_sb;
            app.state.hover_summary = new_hover;
            if changed {
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            // Return keyboard focus to main window when clicking outside edit boxes.
            let _ = unsafe { SetFocus(Some(hwnd)) };

            if app.state.help_open {
                app.state.help_open = false;
                refresh_window(hwnd, app);
                return LRESULT(0);
            }

            if let Some(id) = app.hit_button(x, y) {
                if let Some(pp) = app.state.print_preview.as_mut() {
                    if pp.printer_dropdown_open
                        && !matches!(
                            id,
                            ButtonId::PpPrinterDropdown
                                | ButtonId::PpSelectPrinter(_)
                                | ButtonId::PpPrinterPrev
                                | ButtonId::PpPrinterNext
                        )
                    {
                        pp.printer_dropdown_open = false;
                        refresh_window(hwnd, app);
                        return LRESULT(0);
                    }
                }
                handle_button_click(hwnd, app, id);
                return LRESULT(0);
            }
            if let Some(pp) = app.state.print_preview.as_mut() {
                if pp.printer_dropdown_open {
                    pp.printer_dropdown_open = false;
                    refresh_window(hwnd, app);
                }
                return LRESULT(0);
            }
            if let Some((_, page_idx, y_tw)) = app
                .sidebar_hits
                .iter()
                .find(|(r, ..)| x >= r.left && x < r.right && y >= r.top && y < r.bottom)
                .copied()
            {
                app.state.goto_page(page_idx + 1);
                if y_tw > 0 {
                    let dpi = app.state.effective_dpi(app.dpi);
                    let py = ((y_tw as f64 / 1440.0) * dpi as f64).round() as i32;
                    app.state.scroll_y = (py - app.sc(40)).max(0);
                }
                refresh_window(hwnd, app);
                return LRESULT(0);
            }
            if x >= app.sheet.vp_left && y >= app.sheet.vp_top && app.state.source_path.is_some() {
                app.dragging = true;
                app.drag_moved = false;
                app.drag_start_x = x;
                app.drag_start_y = y;
                app.drag_origin_scroll_x = app.state.scroll_x;
                app.drag_origin_scroll_y = app.state.scroll_y;
                unsafe {
                    SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let x = lo_i16(lparam);
            let y = hi_i16(lparam);
            if app.dragging {
                app.dragging = false;
                let _ = unsafe { ReleaseCapture() };
                if !app.drag_moved {
                    // Single click on the report sheet inspects the clicked draw-op.
                    if let Some((tx, ty)) = app.client_to_page_twips(x, y) {
                        if app.state.inspect_at(tx, ty).is_some() {
                            app.state.sidebar_open = true;
                            app.state.sidebar_tab = SidebarTab::Inspect;
                            refresh_window(hwnd, app);
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            let mut pt = windows::Win32::Foundation::POINT {
                x: lo_i16(lparam),
                y: hi_i16(lparam),
            };
            unsafe {
                let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
            }
            let panel_w = app.sc(316);
            if let Some(pp) = app.state.print_preview.as_mut() {
                if pt.x < panel_w && pp.printer_dropdown_open {
                    if delta > 0 {
                        pp.printer_scroll = pp.printer_scroll.saturating_sub(1);
                    } else if pp.printer_scroll + 6 < pp.printers.len() {
                        pp.printer_scroll += 1;
                    }
                } else if delta > 0 {
                    pp.step_prev();
                } else {
                    pp.step_next();
                }
                refresh_window(hwnd, app);
                return LRESULT(0);
            }
            let sb_w = app.sidebar_w();
            if pt.x < sb_w && pt.y >= app.toolbar_h() {
                app.state.sidebar_scroll = (app.state.sidebar_scroll - delta / 2).max(0);
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            } else if is_key_down(VK_CONTROL) {
                if delta > 0 {
                    app.state.zoom_in();
                } else {
                    app.state.zoom_out();
                }
                refresh_window(hwnd, app);
            } else if is_key_down(VK_SHIFT) {
                app.state.scroll_x = (app.state.scroll_x - delta).max(0);
                app.sync_scrollbars(hwnd);
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            } else {
                app.state.scroll_y = (app.state.scroll_y - delta).max(0);
                app.sync_scrollbars(hwnd);
                unsafe {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            LRESULT(0)
        }
        WM_VSCROLL => {
            let code = (wparam.0 & 0xFFFF) as i32;
            let pos = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let step = app.sc(48);
            match windows::Win32::UI::WindowsAndMessaging::SCROLLBAR_COMMAND(code) {
                SB_LINEUP => app.state.scroll_y = (app.state.scroll_y - step).max(0),
                SB_LINEDOWN => app.state.scroll_y += step,
                SB_PAGEUP => {
                    app.state.scroll_y = (app.state.scroll_y - app.sheet.vp_h.max(100)).max(0)
                }
                SB_PAGEDOWN => app.state.scroll_y += app.sheet.vp_h.max(100),
                SB_TOP => app.state.scroll_y = 0,
                SB_BOTTOM => app.state.scroll_y = i32::MAX / 2,
                SB_THUMBTRACK => app.state.scroll_y = pos,
                _ => {}
            }
            app.sync_scrollbars(hwnd);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_HSCROLL => {
            let code = (wparam.0 & 0xFFFF) as i32;
            let pos = ((wparam.0 >> 16) & 0xFFFF) as i32;
            let step = app.sc(48);
            match windows::Win32::UI::WindowsAndMessaging::SCROLLBAR_COMMAND(code) {
                SB_LINEUP => app.state.scroll_x = (app.state.scroll_x - step).max(0),
                SB_LINEDOWN => app.state.scroll_x += step,
                SB_PAGEUP => {
                    app.state.scroll_x = (app.state.scroll_x - app.sheet.vp_w.max(100)).max(0)
                }
                SB_PAGEDOWN => app.state.scroll_x += app.sheet.vp_w.max(100),
                SB_THUMBTRACK => app.state.scroll_x = pos,
                _ => {}
            }
            app.sync_scrollbars(hwnd);
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16);
            let ctrl = is_key_down(VK_CONTROL);
            let shift = is_key_down(VK_SHIFT);
            if app.state.print_preview.is_some() {
                let dd_open = app
                    .state
                    .print_preview
                    .as_ref()
                    .is_some_and(|p| p.printer_dropdown_open);
                if dd_open {
                    match vk {
                        VK_ESCAPE | VK_RETURN => {
                            if let Some(pp) = app.state.print_preview.as_mut() {
                                pp.printer_dropdown_open = false;
                            }
                            refresh_window(hwnd, app);
                        }
                        VK_UP => {
                            if let Some(pp) = app.state.print_preview.as_mut() {
                                pp.selected_printer = pp.selected_printer.saturating_sub(1);
                                if pp.selected_printer < pp.printer_scroll {
                                    pp.printer_scroll = pp.selected_printer;
                                }
                            }
                            refresh_window(hwnd, app);
                        }
                        VK_DOWN => {
                            if let Some(pp) = app.state.print_preview.as_mut() {
                                if pp.selected_printer + 1 < pp.printers.len() {
                                    pp.selected_printer += 1;
                                    if pp.selected_printer >= pp.printer_scroll + 6 {
                                        pp.printer_scroll = pp.selected_printer.saturating_sub(5);
                                    }
                                }
                            }
                            refresh_window(hwnd, app);
                        }
                        _ => {}
                    }
                    return LRESULT(0);
                }
                match vk {
                    VK_ESCAPE => {
                        app.state.print_preview = None;
                        refresh_window(hwnd, app);
                    }
                    VK_RETURN => trigger_confirm_print(hwnd, app),
                    VK_RIGHT | VK_NEXT | VK_DOWN => {
                        if let Some(pp) = app.state.print_preview.as_mut() {
                            pp.step_next();
                        }
                        refresh_window(hwnd, app);
                    }
                    VK_LEFT | VK_PRIOR | VK_UP => {
                        if let Some(pp) = app.state.print_preview.as_mut() {
                            pp.step_prev();
                        }
                        refresh_window(hwnd, app);
                    }
                    VK_HOME => {
                        if let Some(pp) = app.state.print_preview.as_mut() {
                            pp.preview_pos = 0;
                        }
                        refresh_window(hwnd, app);
                    }
                    VK_END => {
                        if let Some(pp) = app.state.print_preview.as_mut() {
                            let len = pp.selected_page_indices().len();
                            pp.preview_pos = len.saturating_sub(1);
                            pp.clamp_preview_pos();
                        }
                        refresh_window(hwnd, app);
                    }
                    _ => {}
                }
                return LRESULT(0);
            }
            if app.state.help_open {
                if matches!(vk, VK_ESCAPE | VK_F1) {
                    app.state.help_open = false;
                    refresh_window(hwnd, app);
                }
                return LRESULT(0);
            }
            match vk {
                VK_F1 => {
                    app.state.help_open = !app.state.help_open;
                    refresh_window(hwnd, app);
                }
                VK_ESCAPE => unsafe { PostQuitMessage(0) },
                VK_NEXT | VK_RIGHT => {
                    app.state.next_page();
                    refresh_window(hwnd, app);
                }
                VK_PRIOR | VK_LEFT => {
                    app.state.prev_page();
                    refresh_window(hwnd, app);
                }
                VK_HOME => {
                    app.state.first_page();
                    refresh_window(hwnd, app);
                }
                VK_END => {
                    app.state.last_page();
                    refresh_window(hwnd, app);
                }
                VK_DOWN => {
                    app.state.scroll_y += app.sc(64);
                    app.sync_scrollbars(hwnd);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                VK_UP => {
                    app.state.scroll_y = (app.state.scroll_y - app.sc(64)).max(0);
                    app.sync_scrollbars(hwnd);
                    unsafe {
                        let _ = InvalidateRect(Some(hwnd), None, false);
                    }
                }
                VK_F3 => {
                    if shift {
                        app.state.prev_match();
                    } else {
                        app.state.next_match();
                    }
                    refresh_window(hwnd, app);
                }
                VK_OEM_PLUS if ctrl => {
                    app.state.zoom_in();
                    refresh_window(hwnd, app);
                }
                VK_OEM_MINUS if ctrl => {
                    app.state.zoom_out();
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x30) if ctrl => {
                    app.state.reset_zoom();
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x31) if ctrl => {
                    app.state.set_fit_width();
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x32) if ctrl => {
                    app.state.set_fit_page();
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x42) if ctrl => {
                    app.state.sidebar_open = !app.state.sidebar_open;
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x43) if ctrl => trigger_copy_inspected(hwnd, app),
                VIRTUAL_KEY(0x46) if ctrl => {
                    if !app.find_edit.is_invalid() {
                        let _ = unsafe { SetFocus(Some(app.find_edit)) };
                    }
                }
                VIRTUAL_KEY(0x4F) if ctrl => trigger_open(hwnd, app),
                VIRTUAL_KEY(0x50) if ctrl => trigger_print(hwnd, app),
                VIRTUAL_KEY(0x53) if ctrl => trigger_export_pdf(hwnd, app),
                VIRTUAL_KEY(0x4E) if !ctrl => {
                    app.state.next_page();
                    refresh_window(hwnd, app);
                }
                VIRTUAL_KEY(0x50) if !ctrl => {
                    app.state.prev_page();
                    refresh_window(hwnd, app);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn fill_solid(hdc: HDC, r: RECT, color: COLORREF) {
    let b = unsafe { CreateSolidBrush(color) };
    unsafe {
        let _ = FillRect(hdc, &r, b);
        let _ = DeleteObject(HGDIOBJ(b.0));
    }
}

fn draw_hline(hdc: HDC, x0: i32, x1: i32, y: i32, color: COLORREF) {
    let p = unsafe { CreatePen(PS_SOLID, 1, color) };
    unsafe {
        let prev = SelectObject(hdc, HGDIOBJ(p.0));
        let _ = MoveToEx(hdc, x0, y, None);
        let _ = LineTo(hdc, x1, y);
        let _ = SelectObject(hdc, prev);
        let _ = DeleteObject(HGDIOBJ(p.0));
    }
}

fn draw_vline(hdc: HDC, x: i32, y0: i32, y1: i32, color: COLORREF) {
    let p = unsafe { CreatePen(PS_SOLID, 1, color) };
    unsafe {
        let prev = SelectObject(hdc, HGDIOBJ(p.0));
        let _ = MoveToEx(hdc, x, y0, None);
        let _ = LineTo(hdc, x, y1);
        let _ = SelectObject(hdc, prev);
        let _ = DeleteObject(HGDIOBJ(p.0));
    }
}

#[derive(Clone, Copy)]
struct PillStyle {
    radius: i32,
    fill: COLORREF,
    border: COLORREF,
    text_color: COLORREF,
}

fn draw_pill(hdc: HDC, r: RECT, text: &str, font: HFONT, style: PillStyle) {
    let b = unsafe { CreateSolidBrush(style.fill) };
    let p = unsafe { CreatePen(PS_SOLID, 1, style.border) };
    unsafe {
        let prev_b = SelectObject(hdc, HGDIOBJ(b.0));
        let prev_p = SelectObject(hdc, HGDIOBJ(p.0));
        let _ = RoundRect(
            hdc,
            r.left,
            r.top,
            r.right,
            r.bottom,
            style.radius,
            style.radius,
        );
        let _ = SelectObject(hdc, prev_b);
        let _ = SelectObject(hdc, prev_p);
        let _ = DeleteObject(HGDIOBJ(b.0));
        let _ = DeleteObject(HGDIOBJ(p.0));
    }
    draw_label(
        hdc,
        r,
        text,
        font,
        style.text_color,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn draw_label(
    hdc: HDC,
    mut r: RECT,
    text: &str,
    font: HFONT,
    color: COLORREF,
    flags: windows::Win32::Graphics::Gdi::DRAW_TEXT_FORMAT,
) {
    if text.is_empty() {
        return;
    }
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let prev_f = SelectObject(hdc, HGDIOBJ(font.0));
        let _ = SetTextAlign(hdc, TA_LEFT | TA_TOP);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, color);
        let _ = DrawTextW(hdc, &mut wide, &mut r, flags);
        let _ = SelectObject(hdc, prev_f);
    }
}

fn paint_all(hwnd: HWND, app: &mut WindowApp) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let cw = (client.right - client.left).max(1);
    let ch = (client.bottom - client.top).max(1);
    app.layout_chrome(cw, ch);

    let mem_dc = unsafe { CreateCompatibleDC(Some(hdc)) };
    let bmp = unsafe { CreateCompatibleBitmap(hdc, cw, ch) };
    let prev_bmp = unsafe { SelectObject(mem_dc, HGDIOBJ(bmp.0)) };

    if app.state.print_preview.is_some() {
        app.sheet = SheetGeom::default();
        app.sync_scrollbars(hwnd);
        paint_print_preview(mem_dc, app, cw, ch);
        unsafe {
            let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
            let _ = SelectObject(mem_dc, prev_bmp);
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(mem_dc);
            let _ = EndPaint(hwnd, &ps);
        }
        return;
    }

    let tb_h = app.toolbar_h();
    let st_h = app.status_h();
    let sb_w = app.sidebar_w();
    let vp_top = tb_h;
    let vp_bottom = (ch - st_h).max(vp_top + 1);
    let vp_h = (vp_bottom - vp_top).max(1);
    let vp_w = (cw - sb_w).max(1);

    // 1. Canvas viewport (rendered first so toolbar & sidebar clip cleanly over any overhang).
    let canvas_rect = RECT {
        left: sb_w,
        top: vp_top,
        right: cw,
        bottom: vp_bottom,
    };
    fill_solid(mem_dc, canvas_rect, C_CANVAS_BG);

    if app.state.source_path.is_some() {
        paint_report_sheet(hwnd, mem_dc, app, sb_w, vp_top, vp_w, vp_h);
    } else {
        app.sheet = SheetGeom::default();
        app.sync_scrollbars(hwnd);
        paint_welcome(mem_dc, app, sb_w, vp_top, vp_w, vp_h);
    }

    // 2. Left collapsible sidebar.
    if sb_w > 0 {
        paint_sidebar(mem_dc, app, sb_w, vp_top, vp_bottom);
    } else {
        app.sidebar_hits.clear();
    }

    // 3. Top toolbar.
    paint_toolbar(mem_dc, app, cw, tb_h);

    // 4. Bottom status bar.
    paint_status_bar(mem_dc, app, cw, vp_bottom, ch);

    // 5. Optional keyboard shortcuts help overlay (`F1` / `?`).
    if app.state.help_open {
        paint_help_overlay(mem_dc, app, cw, ch);
    }

    unsafe {
        let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, prev_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}

fn paint_report_sheet(
    hwnd: HWND,
    mem_dc: HDC,
    app: &mut WindowApp,
    vp_left: i32,
    vp_top: i32,
    vp_w: i32,
    vp_h: i32,
) {
    let margin = app.sc(24);
    let prev_zoom = app.state.zoom_pct;
    app.state
        .resolve_zoom_for_viewport(vp_w, vp_h, app.dpi, margin);
    if app.state.zoom_pct != prev_zoom {
        let title = to_wide_null(&app.state.window_title());
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(title.as_ptr()));
        }
    }
    let Some(page) = app.state.doc.pages.get(app.state.page_index).cloned() else {
        app.sheet = SheetGeom::default();
        return;
    };
    let dpi = app.state.effective_dpi(app.dpi);
    let sheet_w = ((page.size.width.0 as f64 / 1440.0) * dpi as f64).round() as i32;
    let sheet_h = ((page.size.height.0 as f64 / 1440.0) * dpi as f64).round() as i32;

    app.sheet = SheetGeom {
        valid: true,
        vp_left,
        vp_top,
        vp_w,
        vp_h,
        sheet_x: 0,
        sheet_y: 0,
        sheet_w,
        sheet_h,
        dpi,
    };
    app.sync_scrollbars(hwnd);

    let sheet_x = vp_left + ((vp_w - sheet_w) / 2).max(margin) - app.state.scroll_x;
    let sheet_y = vp_top + ((vp_h - sheet_h) / 2).max(margin) - app.state.scroll_y;
    app.sheet.sheet_x = sheet_x;
    app.sheet.sheet_y = sheet_y;

    // Crisp drop shadow + white sheet.
    let sh = app.sc(6);
    fill_solid(
        mem_dc,
        RECT {
            left: sheet_x + sh,
            top: sheet_y + sh,
            right: sheet_x + sheet_w + sh,
            bottom: sheet_y + sheet_h + sh,
        },
        C_SHADOW,
    );
    fill_solid(
        mem_dc,
        RECT {
            left: sheet_x,
            top: sheet_y,
            right: sheet_x + sheet_w,
            bottom: sheet_y + sheet_h,
        },
        C_PAPER,
    );

    let metrics = DeviceMetrics {
        dpi_x: dpi,
        dpi_y: dpi,
        offset_x: -sheet_x,
        offset_y: -sheet_y,
    };
    let saved_dc = unsafe { SaveDC(mem_dc) };
    paint_page_to_hdc(mem_dc, &page, &app.state.doc.assets, metrics);
    if saved_dc != 0 {
        unsafe {
            let _ = RestoreDC(mem_dc, saved_dc);
        }
    }

    // Paint search match outlines (all matches on this page, active match thicker bright amber).
    let ox = page.origin.x.0;
    let oy = page.origin.y.0;
    for (idx, m) in app.state.matches.iter().enumerate() {
        if m.page_index != app.state.page_index {
            continue;
        }
        let is_active = app.state.active_match == Some(idx);
        let color = if is_active { C_AMBER } else { C_AMBER_DIM };
        let width = if is_active { 3 } else { 1 };
        draw_outline_box(
            mem_dc,
            metrics.x_px(ox + m.bounds.left.0) - 2,
            metrics.y_px(oy + m.bounds.top.0) - 2,
            metrics.x_px(ox + m.bounds.left.0 + m.bounds.width.0) + 2,
            metrics.y_px(oy + m.bounds.top.0 + m.bounds.height.0) + 2,
            color,
            width,
        );
    }

    // Paint cyan inspector selection outline around the clicked object.
    if let Some(ref insp) = app.state.inspected {
        if insp.page_index == app.state.page_index {
            draw_outline_box(
                mem_dc,
                metrics.x_px(ox + insp.bounds.left.0) - 1,
                metrics.y_px(oy + insp.bounds.top.0) - 1,
                metrics.x_px(ox + insp.bounds.left.0 + insp.bounds.width.0) + 1,
                metrics.y_px(oy + insp.bounds.top.0 + insp.bounds.height.0) + 1,
                C_CYAN,
                2,
            );
        }
    }
}

fn draw_outline_box(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, color: COLORREF, width: i32) {
    let pen = unsafe { CreatePen(PS_SOLID, width, color) };
    let null_b = unsafe { GetStockObject(NULL_BRUSH) };
    unsafe {
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let prev_b = SelectObject(hdc, null_b);
        let _ = Rectangle(hdc, x0, y0, x1, y1);
        let _ = SelectObject(hdc, prev_p);
        let _ = SelectObject(hdc, prev_b);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn paint_welcome(mem_dc: HDC, app: &WindowApp, left: i32, top: i32, w: i32, h: i32) {
    let card_w = app.sc(420);
    let card_h = app.sc(210);
    let cx = left + w / 2;
    let cy = top + h / 2;
    let card = RECT {
        left: cx - card_w / 2,
        top: cy - card_h / 2,
        right: cx + card_w / 2,
        bottom: cy + card_h / 2,
    };
    let b = unsafe { CreateSolidBrush(C_TOOLBAR_BG) };
    let p = unsafe { CreatePen(PS_SOLID, 1, C_BORDER) };
    unsafe {
        let pb = SelectObject(mem_dc, HGDIOBJ(b.0));
        let pp = SelectObject(mem_dc, HGDIOBJ(p.0));
        let _ = RoundRect(
            mem_dc,
            card.left,
            card.top,
            card.right,
            card.bottom,
            app.sc(12),
            app.sc(12),
        );
        let _ = SelectObject(mem_dc, pb);
        let _ = SelectObject(mem_dc, pp);
        let _ = DeleteObject(HGDIOBJ(b.0));
        let _ = DeleteObject(HGDIOBJ(p.0));
    }
    draw_label(
        mem_dc,
        RECT {
            left: card.left,
            top: card.top + app.sc(28),
            right: card.right,
            bottom: card.top + app.sc(64),
        },
        "rpt-viewer",
        app.ui_font_title,
        C_TEXT,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    draw_label(
        mem_dc,
        RECT {
            left: card.left + app.sc(20),
            top: card.top + app.sc(66),
            right: card.right - app.sc(20),
            bottom: card.top + app.sc(104),
        },
        "Drop any Crystal Reports (.rpt) file here, or press Ctrl+O",
        app.ui_font,
        C_MUTED,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
    if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::WelcomeOpen) {
        let hovered = app.hovered_btn == Some(ButtonId::WelcomeOpen);
        let fill = if hovered {
            rgb(0x25, 0x63, 0xeb)
        } else {
            C_ACCENT
        };
        draw_pill(
            mem_dc,
            btn.rect,
            &btn.label,
            app.ui_font_bold,
            PillStyle {
                radius: app.sc(8),
                fill,
                border: fill,
                text_color: C_PAPER,
            },
        );
    }
}

fn paint_toolbar(mem_dc: HDC, app: &WindowApp, cw: i32, tb_h: i32) {
    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top: 0,
            right: cw,
            bottom: tb_h,
        },
        C_TOOLBAR_BG,
    );
    draw_hline(mem_dc, 0, cw, tb_h - 1, C_BORDER);

    for btn in &app.buttons {
        // Skip sidebar/overlay/welcome buttons (painted in their own panels).
        if matches!(
            btn.id,
            ButtonId::TabPages
                | ButtonId::TabOutline
                | ButtonId::TabParams
                | ButtonId::TabInspect
                | ButtonId::ParamSelect(_)
                | ButtonId::ParamChoice(_)
                | ButtonId::ParamApply
                | ButtonId::ParamReset
                | ButtonId::CopyInspected
                | ButtonId::CloseHelp
                | ButtonId::WelcomeOpen
        ) {
            continue;
        }
        let hovered = app.hovered_btn == Some(btn.id);
        let (fill, border, fg) = if btn.active {
            (C_ACCENT_DARK, C_ACCENT, C_TEXT)
        } else if hovered {
            (C_BTN_HOVER, C_BORDER, C_TEXT)
        } else {
            (C_BTN_BG, C_BORDER, C_TEXT)
        };
        draw_pill(
            mem_dc,
            btn.rect,
            &btn.label,
            app.ui_font,
            PillStyle {
                radius: app.sc(6),
                fill,
                border,
                text_color: fg,
            },
        );
    }

    // Draw "Page X / Y" indicator between PrevPage and NextPage buttons.
    if let (Some(prev_b), Some(next_b)) = (
        app.buttons.iter().find(|b| b.id == ButtonId::PrevPage),
        app.buttons.iter().find(|b| b.id == ButtonId::NextPage),
    ) {
        let total = app.state.page_count();
        let cur = if total == 0 {
            0
        } else {
            app.state.page_index + 1
        };
        let label = format!("Page {cur} / {total}");
        draw_label(
            mem_dc,
            RECT {
                left: prev_b.rect.right,
                top: 0,
                right: next_b.rect.left,
                bottom: tb_h,
            },
            &label,
            app.ui_font_bold,
            C_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // Draw "100%" indicator between ZoomOut and ZoomIn buttons.
    if let (Some(zo), Some(zi)) = (
        app.buttons.iter().find(|b| b.id == ButtonId::ZoomOut),
        app.buttons.iter().find(|b| b.id == ButtonId::ZoomIn),
    ) {
        let label = format!("{}%", app.state.zoom_pct);
        draw_label(
            mem_dc,
            RECT {
                left: zo.rect.right,
                top: 0,
                right: zi.rect.left,
                bottom: tb_h,
            },
            &label,
            app.ui_font,
            C_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    // Draw search match counter next to the Find edit box when searching.
    if let (Some(_), Some(fp)) = (
        &app.state.search_query,
        app.buttons.iter().find(|b| b.id == ButtonId::FindPrev),
    ) {
        let badge = if let Some(idx) = app.state.active_match {
            format!("{}/{}", idx + 1, app.state.matches.len())
        } else {
            "0/0".to_string()
        };
        let edit_w = app.sc(140);
        let badge_r = RECT {
            left: fp.rect.left - edit_w - app.sc(60),
            top: 0,
            right: fp.rect.left - edit_w - app.sc(8),
            bottom: tb_h,
        };
        draw_label(
            mem_dc,
            badge_r,
            &badge,
            app.ui_font_small,
            if app.state.matches.is_empty() {
                C_MUTED
            } else {
                C_AMBER
            },
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

fn paint_sidebar(mem_dc: HDC, app: &mut WindowApp, sb_w: i32, top: i32, bottom: i32) {
    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top,
            right: sb_w,
            bottom,
        },
        C_SIDEBAR_BG,
    );
    draw_vline(mem_dc, sb_w - 1, top, bottom, C_BORDER);

    // Draw the 4 tab pills.
    for btn in &app.buttons {
        if !matches!(
            btn.id,
            ButtonId::TabPages | ButtonId::TabOutline | ButtonId::TabParams | ButtonId::TabInspect
        ) {
            continue;
        }
        let hovered = app.hovered_btn == Some(btn.id);
        let (fill, border, fg) = if btn.active {
            (C_ACCENT_DARK, C_ACCENT, C_TEXT)
        } else if hovered {
            (C_BTN_HOVER, C_BORDER, C_TEXT)
        } else {
            (C_BTN_BG, C_BORDER, C_MUTED)
        };
        draw_pill(
            mem_dc,
            btn.rect,
            &btn.label,
            app.ui_font_small,
            PillStyle {
                radius: app.sc(5),
                fill,
                border,
                text_color: fg,
            },
        );
    }

    let body_top = top + app.sc(42);
    draw_hline(mem_dc, 0, sb_w - 1, body_top - 1, C_BORDER);
    app.sidebar_hits.clear();

    match app.state.sidebar_tab {
        SidebarTab::Pages => paint_sidebar_thumbs(mem_dc, app, sb_w, body_top, bottom),
        SidebarTab::Outline => paint_sidebar_outline(mem_dc, app, sb_w, body_top, bottom),
        SidebarTab::Params => paint_sidebar_params(mem_dc, app, sb_w, body_top, bottom),
        SidebarTab::Inspect => paint_sidebar_inspect(mem_dc, app, sb_w, body_top, bottom),
    }
}

fn paint_sidebar_params(mem_dc: HDC, app: &WindowApp, sb_w: i32, body_top: i32, bottom: i32) {
    let pad = app.sc(12);
    if app.state.params.is_empty() {
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: body_top + app.sc(16),
                right: sb_w - pad,
                bottom: body_top + app.sc(52),
            },
            "This report has no declared parameters.",
            app.ui_font,
            C_TEXT,
            DT_LEFT | DT_WORDBREAK,
        );
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: body_top + app.sc(58),
                right: sb_w - pad,
                bottom: body_top + app.sc(110),
            },
            "Open a parameterized .rpt report (or pass -p Name=Value on the CLI) to edit values and re-render live.",
            app.ui_font_small,
            C_MUTED,
            DT_LEFT | DT_WORDBREAK,
        );
        return;
    }

    // Paint parameter selector cards.
    for btn in &app.buttons {
        let hovered = app.hovered_btn == Some(btn.id);
        match btn.id {
            ButtonId::ParamSelect(idx) => {
                let (fill, border) = if btn.active {
                    (C_ACCENT_DARK, C_ACCENT)
                } else if hovered {
                    (C_BTN_HOVER, C_BORDER)
                } else {
                    (C_BTN_BG, C_BORDER)
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    "",
                    app.ui_font,
                    PillStyle {
                        radius: app.sc(6),
                        fill,
                        border,
                        text_color: C_TEXT,
                    },
                );
                if let Some(p) = app.state.params.get(idx) {
                    let l = btn.rect.left + app.sc(8);
                    let r = btn.rect.right - app.sc(8);
                    let mid = btn.rect.top + app.sc(17);
                    let title = if p.modified {
                        format!("\u{2022} {}", p.name)
                    } else {
                        p.name.clone()
                    };
                    draw_label(
                        mem_dc,
                        RECT {
                            left: l,
                            top: btn.rect.top + app.sc(1),
                            right: r - app.sc(52),
                            bottom: mid,
                        },
                        &title,
                        app.ui_font_bold,
                        if p.modified { C_AMBER } else { C_TEXT },
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                    draw_label(
                        mem_dc,
                        RECT {
                            left: r - app.sc(52),
                            top: btn.rect.top + app.sc(1),
                            right: r,
                            bottom: mid,
                        },
                        p.kind_label(),
                        app.ui_font_small,
                        C_CYAN,
                        DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
                    );
                    let val_display = if p.value_text.is_empty() {
                        "(empty / null)".to_string()
                    } else {
                        p.value_text.clone()
                    };
                    draw_label(
                        mem_dc,
                        RECT {
                            left: l,
                            top: mid,
                            right: r,
                            bottom: btn.rect.bottom - app.sc(1),
                        },
                        &val_display,
                        app.ui_font_small,
                        C_MUTED,
                        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                    );
                }
            }
            ButtonId::ParamChoice(_) => {
                let (fill, border) = if btn.active {
                    (C_ACCENT_DARK, C_ACCENT)
                } else if hovered {
                    (C_BTN_HOVER, C_BORDER)
                } else {
                    (C_BTN_BG, C_BORDER)
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    &btn.label,
                    app.ui_font_small,
                    PillStyle {
                        radius: app.sc(4),
                        fill,
                        border,
                        text_color: C_TEXT,
                    },
                );
            }
            ButtonId::ParamApply => {
                let fill = if hovered {
                    rgb(0x25, 0x63, 0xeb)
                } else {
                    C_ACCENT
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    &btn.label,
                    app.ui_font_bold,
                    PillStyle {
                        radius: app.sc(6),
                        fill,
                        border: fill,
                        text_color: C_PAPER,
                    },
                );
            }
            ButtonId::ParamReset => {
                let fill = if hovered { C_BTN_HOVER } else { C_BTN_BG };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    &btn.label,
                    app.ui_font_small,
                    PillStyle {
                        radius: app.sc(6),
                        fill,
                        border: C_BORDER,
                        text_color: C_TEXT,
                    },
                );
            }
            _ => {}
        }
    }

    // Label directly above the inline parameter EDIT box.
    if let Some(last_p) = app
        .buttons
        .iter()
        .rfind(|b| matches!(b.id, ButtonId::ParamSelect(_)))
    {
        let lbl_y = last_p.rect.bottom + app.sc(8);
        if lbl_y + app.sc(18) < bottom {
            let prompt_lbl = app
                .state
                .selected_param
                .and_then(|i| app.state.params.get(i))
                .map(|p| {
                    if p.prompt.is_empty() {
                        format!("VALUE FOR {}", p.name.to_uppercase())
                    } else {
                        p.prompt.clone()
                    }
                })
                .unwrap_or_else(|| "VALUE".to_string());
            draw_label(
                mem_dc,
                RECT {
                    left: app.sc(10),
                    top: lbl_y,
                    right: sb_w - app.sc(10),
                    bottom: lbl_y + app.sc(18),
                },
                &prompt_lbl,
                app.ui_font_small,
                C_CYAN,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
        }
    }
}

fn paint_sidebar_thumbs(mem_dc: HDC, app: &mut WindowApp, sb_w: i32, body_top: i32, bottom: i32) {
    let total = app.state.page_count();
    let pad = app.sc(14);
    let max_tw = sb_w - 2 * pad - app.sc(6);
    let slot_h = app.sc(176);
    let cap_h = app.sc(20);
    let max_scroll = ((total as i32) * slot_h - (bottom - body_top) + pad).max(0);
    app.state.sidebar_scroll = app.state.sidebar_scroll.clamp(0, max_scroll);
    let scroll = app.state.sidebar_scroll;

    for pi in 0..total {
        let card_top = body_top + app.sc(10) + pi as i32 * slot_h - scroll;
        let card_bot = card_top + slot_h - app.sc(10);
        if card_bot < body_top || card_top > bottom {
            continue;
        }
        let thumb_h_max = card_bot - card_top - cap_h - app.sc(8);
        let (dw, dh) = if let Some(th) = app.get_or_build_thumb(pi) {
            let scale = (max_tw as f64 / th.width.max(1) as f64)
                .min(thumb_h_max.max(20) as f64 / th.height.max(1) as f64);
            (
                (th.width as f64 * scale).round() as i32,
                (th.height as f64 * scale).round() as i32,
            )
        } else {
            (app.sc(110), app.sc(140))
        };
        let tx = (sb_w - dw) / 2;
        let ty = card_top + app.sc(4);

        let hit_r = RECT {
            left: app.sc(8),
            top: card_top,
            right: sb_w - app.sc(9),
            bottom: card_bot,
        };
        let hit_idx = app.sidebar_hits.len();
        app.sidebar_hits.push((hit_r, pi, 0));

        let is_cur = pi == app.state.page_index;
        let is_hov = app.hovered_sidebar_idx == Some(hit_idx);
        if is_cur || is_hov {
            fill_solid(mem_dc, hit_r, if is_cur { C_ACCENT_DARK } else { C_BTN_BG });
        }

        // White paper rect + thumbnail blit.
        fill_solid(
            mem_dc,
            RECT {
                left: tx,
                top: ty,
                right: tx + dw,
                bottom: ty + dh,
            },
            C_PAPER,
        );
        if let Some(th) = app.get_or_build_thumb(pi) {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: th.width as i32,
                    biHeight: -(th.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            unsafe {
                let _ = StretchDIBits(
                    mem_dc,
                    tx,
                    ty,
                    dw,
                    dh,
                    0,
                    0,
                    th.width as i32,
                    th.height as i32,
                    Some(th.bgra.as_ptr().cast()),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
        draw_outline_box(
            mem_dc,
            tx,
            ty,
            tx + dw,
            ty + dh,
            if is_cur { C_ACCENT } else { C_BORDER },
            if is_cur { 2 } else { 1 },
        );
        draw_label(
            mem_dc,
            RECT {
                left: hit_r.left,
                top: ty + dh + app.sc(2),
                right: hit_r.right,
                bottom: card_bot,
            },
            &format!("Page {}", pi + 1),
            if is_cur {
                app.ui_font_bold
            } else {
                app.ui_font_small
            },
            if is_cur { C_TEXT } else { C_MUTED },
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

fn paint_sidebar_outline(mem_dc: HDC, app: &mut WindowApp, sb_w: i32, body_top: i32, bottom: i32) {
    let row_h = app.sc(26);
    let count = app.state.outline.len();
    let max_scroll = ((count as i32) * row_h - (bottom - body_top) + app.sc(12)).max(0);
    app.state.sidebar_scroll = app.state.sidebar_scroll.clamp(0, max_scroll);
    let scroll = app.state.sidebar_scroll;

    for idx in 0..count {
        let entry = &app.state.outline[idx];
        let y0 = body_top + app.sc(6) + idx as i32 * row_h - scroll;
        let y1 = y0 + row_h;
        if y1 < body_top || y0 > bottom {
            continue;
        }
        let hit_r = RECT {
            left: app.sc(6),
            top: y0,
            right: sb_w - app.sc(7),
            bottom: y1,
        };
        let hit_idx = app.sidebar_hits.len();
        app.sidebar_hits
            .push((hit_r, entry.page_index, entry.y_twips));

        let is_cur = entry.page_index == app.state.page_index;
        let is_hov = app.hovered_sidebar_idx == Some(hit_idx);
        if is_hov {
            fill_solid(mem_dc, hit_r, C_BTN_HOVER);
        } else if is_cur {
            fill_solid(mem_dc, hit_r, C_ACCENT_DARK);
        }
        let indent = app.sc(10 + (entry.level.min(4) as i32) * 14);
        let pg_w = app.sc(34);
        draw_label(
            mem_dc,
            RECT {
                left: hit_r.left + indent,
                top: y0,
                right: hit_r.right - pg_w,
                bottom: y1,
            },
            &entry.label,
            if entry.level == 0 {
                app.ui_font
            } else {
                app.ui_font_small
            },
            if is_cur { C_TEXT } else { C_MUTED },
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        draw_label(
            mem_dc,
            RECT {
                left: hit_r.right - pg_w,
                top: y0,
                right: hit_r.right - app.sc(6),
                bottom: y1,
            },
            &format!("p{}", entry.page_index + 1),
            app.ui_font_small,
            C_MUTED,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
    }
}

fn paint_sidebar_inspect(mem_dc: HDC, app: &WindowApp, sb_w: i32, body_top: i32, bottom: i32) {
    let pad = app.sc(12);
    let mut y = body_top + app.sc(10);
    let line = app.sc(19);
    let r_full = |y0: i32, h: i32| RECT {
        left: pad,
        top: y0,
        right: sb_w - pad,
        bottom: (y0 + h).min(bottom),
    };

    draw_label(
        mem_dc,
        r_full(y, line),
        "REPORT SUMMARY",
        app.ui_font_small,
        C_ACCENT,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    y += line + app.sc(4);

    let total_ops: usize = app.state.doc.pages.iter().map(|p| p.ops.len()).sum();
    let cur_ops = app
        .state
        .doc
        .pages
        .get(app.state.page_index)
        .map_or(0, |p| p.ops.len());
    let summary_lines = [
        format!("File: {}", app.state.file_display_name()),
        format!("Pages: {}", app.state.page_count()),
        format!("Paper: {}", app.state.paper_label()),
        format!("Draw ops: {cur_ops} on page ({total_ops} total)"),
        format!("Images: {} asset(s)", app.state.doc.assets.len()),
        format!("Warnings: {}", app.state.doc.diagnostics.len()),
    ];
    for s in &summary_lines {
        draw_label(
            mem_dc,
            r_full(y, line),
            s,
            app.ui_font_small,
            C_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        y += line;
    }

    y += app.sc(10);
    draw_hline(mem_dc, pad, sb_w - pad, y, C_BORDER);
    y += app.sc(10);

    draw_label(
        mem_dc,
        r_full(y, line),
        "SELECTED OBJECT",
        app.ui_font_small,
        C_CYAN,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    y += line + app.sc(4);

    if let Some(ref insp) = app.state.inspected {
        let info = [
            format!("Section: {}", insp.section),
            format!("Object:  {}", insp.object_name),
            format!("Kind:    {}", insp.kind),
            format!(
                "Bounds:  ({},{}) {}×{} tw",
                insp.bounds.left.0, insp.bounds.top.0, insp.bounds.width.0, insp.bounds.height.0
            ),
        ];
        for s in &info {
            draw_label(
                mem_dc,
                r_full(y, line),
                s,
                app.ui_font_small,
                C_TEXT,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            y += line;
        }
        y += app.sc(4);
        draw_label(
            mem_dc,
            r_full(y, app.sc(72)),
            &insp.detail,
            app.ui_font_small,
            C_MUTED,
            DT_LEFT | DT_WORDBREAK | DT_NOPREFIX,
        );
        y += app.sc(76);
        if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::CopyInspected) {
            let hovered = app.hovered_btn == Some(ButtonId::CopyInspected);
            draw_pill(
                mem_dc,
                btn.rect,
                &btn.label,
                app.ui_font_small,
                PillStyle {
                    radius: app.sc(6),
                    fill: if hovered { C_BTN_HOVER } else { C_BTN_BG },
                    border: C_CYAN,
                    text_color: C_TEXT,
                },
            );
            y = btn.rect.bottom + app.sc(10);
        }
    } else {
        draw_label(
            mem_dc,
            r_full(y, app.sc(36)),
            "Click any object on the report sheet to inspect its section, name, bounds, and font.",
            app.ui_font_small,
            C_MUTED,
            DT_LEFT | DT_WORDBREAK,
        );
        y += app.sc(42);
    }

    if !app.state.doc.diagnostics.is_empty() && y + line < bottom {
        draw_hline(mem_dc, pad, sb_w - pad, y, C_BORDER);
        y += app.sc(8);
        draw_label(
            mem_dc,
            r_full(y, line),
            "DIAGNOSTICS",
            app.ui_font_small,
            C_AMBER,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        y += line + app.sc(2);
        for d in app.state.doc.diagnostics.iter().take(6) {
            if y + line > bottom {
                break;
            }
            draw_label(
                mem_dc,
                r_full(y, line),
                &d.message,
                app.ui_font_small,
                C_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
            );
            y += line;
        }
    }
}

fn paint_status_bar(mem_dc: HDC, app: &WindowApp, cw: i32, top: i32, bottom: i32) {
    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top,
            right: cw,
            bottom,
        },
        C_STATUS_BG,
    );
    draw_hline(mem_dc, 0, cw, top, C_BORDER);
    let pad = app.sc(10);

    let mut left_parts = Vec::new();
    left_parts.push(app.state.file_display_name().to_string());
    let paper = app.state.paper_label();
    if !paper.is_empty() {
        left_parts.push(paper);
    }
    if let Some(ref hov) = app.state.hover_summary {
        left_parts.push(hov.clone());
    } else if let Some(ref status) = app.state.status_banner {
        left_parts.push(status.clone());
    }
    let left_text = left_parts.join("  \u{00B7}  ");

    let zoom_tag = match app.state.zoom_mode {
        ZoomMode::FitWidth => format!("{}% (Fit Width)", app.state.zoom_pct),
        ZoomMode::FitPage => format!("{}% (Fit Page)", app.state.zoom_pct),
        ZoomMode::Custom(p) => format!("{p}%"),
    };
    let right_text = if app.state.source_path.is_some() {
        let diag_n = app.state.doc.diagnostics.len();
        let warn_part = if diag_n > 0 {
            format!("  \u{00B7}  {diag_n} warning(s)")
        } else {
            String::new()
        };
        format!(
            "Page {} of {}  \u{00B7}  {zoom_tag}{warn_part}",
            app.state.page_index + 1,
            app.state.page_count()
        )
    } else {
        "Ready — Ctrl+O to open".to_string()
    };

    let split = (cw * 62) / 100;
    draw_label(
        mem_dc,
        RECT {
            left: pad,
            top,
            right: split,
            bottom,
        },
        &left_text,
        app.ui_font_small,
        C_MUTED,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
    );
    draw_label(
        mem_dc,
        RECT {
            left: split,
            top,
            right: cw - pad,
            bottom,
        },
        &right_text,
        app.ui_font_small,
        C_MUTED,
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
}

fn draw_dashed_outline_box(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, color: COLORREF) {
    let pen = unsafe { CreatePen(PS_DASH, 1, color) };
    let null_b = unsafe { GetStockObject(NULL_BRUSH) };
    unsafe {
        let prev_p = SelectObject(hdc, HGDIOBJ(pen.0));
        let prev_b = SelectObject(hdc, null_b);
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = Rectangle(hdc, x0, y0, x1, y1);
        let _ = SelectObject(hdc, prev_p);
        let _ = SelectObject(hdc, prev_b);
        let _ = DeleteObject(HGDIOBJ(pen.0));
    }
}

fn paint_print_preview(mem_dc: HDC, app: &mut WindowApp, cw: i32, ch: i32) {
    let Some(pp) = app.state.print_preview.clone() else {
        return;
    };
    let panel_w = app.sc(316);
    let pad = app.sc(16);
    let bar_h = app.sc(46);

    // 1. Left settings panel background + divider.
    fill_solid(
        mem_dc,
        RECT {
            left: 0,
            top: 0,
            right: panel_w,
            bottom: ch,
        },
        C_SIDEBAR_BG,
    );
    draw_vline(mem_dc, panel_w - 1, 0, ch, C_BORDER);

    // Header: "Print Preview" + sheet summary.
    draw_label(
        mem_dc,
        RECT {
            left: pad,
            top: app.sc(14),
            right: panel_w - pad,
            bottom: app.sc(44),
        },
        "Print Preview",
        app.ui_font_title,
        C_TEXT,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    let sel_pages = pp.selected_page_indices();
    let total_sheets = pp.total_sheets();
    let summary = format!(
        "{} page{}  \u{00B7}  {} cop{}  \u{00B7}  {} sheet{}",
        sel_pages.len(),
        if sel_pages.len() == 1 { "" } else { "s" },
        pp.copies,
        if pp.copies == 1 { "y" } else { "ies" },
        total_sheets,
        if total_sheets == 1 { "" } else { "s" },
    );
    draw_label(
        mem_dc,
        RECT {
            left: pad,
            top: app.sc(44),
            right: panel_w - pad,
            bottom: app.sc(64),
        },
        &summary,
        app.ui_font_small,
        C_MUTED,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );
    draw_hline(mem_dc, pad, panel_w - pad, app.sc(68), C_BORDER);

    // Section labels anchored directly above their laid-out controls.
    draw_label(
        mem_dc,
        RECT {
            left: pad,
            top: app.sc(76),
            right: panel_w - pad,
            bottom: app.sc(94),
        },
        "PRINTER",
        app.ui_font_small,
        C_CYAN,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE,
    );

    if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::PpPagesAll) {
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: btn.rect.top - app.sc(20),
                right: panel_w - pad,
                bottom: btn.rect.top - app.sc(2),
            },
            "PAGES",
            app.ui_font_small,
            C_CYAN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let PrintPageSelection::Range { from, to } = pp.selection {
        if let (Some(fd), Some(fi), Some(td), Some(ti)) = (
            app.buttons.iter().find(|b| b.id == ButtonId::PpFromDec),
            app.buttons.iter().find(|b| b.id == ButtonId::PpFromInc),
            app.buttons.iter().find(|b| b.id == ButtonId::PpToDec),
            app.buttons.iter().find(|b| b.id == ButtonId::PpToInc),
        ) {
            draw_label(
                mem_dc,
                RECT {
                    left: pad,
                    top: fd.rect.top,
                    right: fd.rect.left - app.sc(4),
                    bottom: fd.rect.bottom,
                },
                "From",
                app.ui_font_small,
                C_MUTED,
                DT_LEFT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_label(
                mem_dc,
                RECT {
                    left: fd.rect.right,
                    top: fd.rect.top,
                    right: fi.rect.left,
                    bottom: fd.rect.bottom,
                },
                &from.to_string(),
                app.ui_font_bold,
                C_TEXT,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
            draw_label(
                mem_dc,
                RECT {
                    left: fi.rect.right + app.sc(6),
                    top: td.rect.top,
                    right: td.rect.left - app.sc(4),
                    bottom: td.rect.bottom,
                },
                "To",
                app.ui_font_small,
                C_MUTED,
                DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
            );
            draw_label(
                mem_dc,
                RECT {
                    left: td.rect.right,
                    top: td.rect.top,
                    right: ti.rect.left,
                    bottom: td.rect.bottom,
                },
                &to.to_string(),
                app.ui_font_bold,
                C_TEXT,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
            );
        }
    }

    if let (Some(cd), Some(ci)) = (
        app.buttons.iter().find(|b| b.id == ButtonId::PpCopiesDec),
        app.buttons.iter().find(|b| b.id == ButtonId::PpCopiesInc),
    ) {
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: cd.rect.top,
                right: cd.rect.left - app.sc(8),
                bottom: cd.rect.bottom,
            },
            "COPIES",
            app.ui_font_small,
            C_CYAN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
        draw_label(
            mem_dc,
            RECT {
                left: cd.rect.right,
                top: cd.rect.top,
                right: ci.rect.left,
                bottom: cd.rect.bottom,
            },
            &pp.copies.to_string(),
            app.ui_font_bold,
            C_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::PpColor) {
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: btn.rect.top - app.sc(20),
                right: panel_w - pad,
                bottom: btn.rect.top - app.sc(2),
            },
            "COLOR MODE",
            app.ui_font_small,
            C_CYAN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::PpOneUp) {
        draw_label(
            mem_dc,
            RECT {
                left: pad,
                top: btn.rect.top - app.sc(20),
                right: panel_w - pad,
                bottom: btn.rect.top - app.sc(2),
            },
            "PREVIEW LAYOUT",
            app.ui_font_small,
            C_CYAN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE,
        );
    }

    if let Some(btn) = app
        .buttons
        .iter()
        .find(|b| b.id == ButtonId::PpSystemDialog)
    {
        draw_hline(
            mem_dc,
            pad,
            panel_w - pad,
            btn.rect.top - app.sc(12),
            C_BORDER,
        );
    }

    // 2. Right live preview stage background + top preview bar.
    fill_solid(
        mem_dc,
        RECT {
            left: panel_w,
            top: 0,
            right: cw,
            bottom: bar_h,
        },
        C_TOOLBAR_BG,
    );
    draw_hline(mem_dc, panel_w, cw, bar_h - 1, C_BORDER);
    fill_solid(
        mem_dc,
        RECT {
            left: panel_w,
            top: bar_h,
            right: cw,
            bottom: ch,
        },
        C_CANVAS_BG,
    );

    // 3. Draw every Print Preview control (defer floating dropdown popover until step 6).
    for btn in &app.buttons {
        let hovered = app.hovered_btn == Some(btn.id);
        match btn.id {
            ButtonId::PpSelectPrinter(_) | ButtonId::PpPrinterPrev | ButtonId::PpPrinterNext => {
                // Painted on top of all panel controls in step 6.
            }
            ButtonId::PpPrinterDropdown => {
                let (fill, border) = if btn.active {
                    (C_ACCENT_DARK, C_ACCENT)
                } else if hovered {
                    (C_BTN_HOVER, C_ACCENT)
                } else {
                    (C_BTN_BG, C_BORDER)
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    "",
                    app.ui_font,
                    PillStyle {
                        radius: app.sc(7),
                        fill,
                        border,
                        text_color: C_TEXT,
                    },
                );
                let inner_l = btn.rect.left + app.sc(10);
                let chev_w = app.sc(24);
                let inner_r = btn.rect.right - chev_w;
                let mid_y = btn.rect.top + app.sc(21);
                draw_label(
                    mem_dc,
                    RECT {
                        left: inner_l,
                        top: btn.rect.top + app.sc(3),
                        right: inner_r,
                        bottom: mid_y,
                    },
                    &btn.label,
                    app.ui_font_bold,
                    C_TEXT,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                let sub = pp
                    .printers
                    .get(pp.selected_printer)
                    .map(|pr| {
                        if pr.is_default {
                            format!("Default  \u{00B7}  {}", pr.driver)
                        } else {
                            pr.driver.clone()
                        }
                    })
                    .unwrap_or_else(|| "System default spooler".to_string());
                draw_label(
                    mem_dc,
                    RECT {
                        left: inner_l,
                        top: mid_y,
                        right: inner_r,
                        bottom: btn.rect.bottom - app.sc(3),
                    },
                    &sub,
                    app.ui_font_small,
                    C_CYAN,
                    DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                );
                draw_label(
                    mem_dc,
                    RECT {
                        left: inner_r,
                        top: btn.rect.top,
                        right: btn.rect.right - app.sc(4),
                        bottom: btn.rect.bottom,
                    },
                    if pp.printer_dropdown_open {
                        "\u{25B4}"
                    } else {
                        "\u{25BE}"
                    },
                    app.ui_font_bold,
                    C_MUTED,
                    DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                );
            }
            ButtonId::PpConfirmPrint => {
                let fill = if hovered {
                    rgb(0x25, 0x63, 0xeb)
                } else {
                    C_ACCENT
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    &btn.label,
                    app.ui_font_bold,
                    PillStyle {
                        radius: app.sc(7),
                        fill,
                        border: fill,
                        text_color: C_PAPER,
                    },
                );
            }
            _ => {
                let (fill, border, fg) = if btn.active {
                    (C_ACCENT_DARK, C_ACCENT, C_TEXT)
                } else if hovered {
                    (C_BTN_HOVER, C_BORDER, C_TEXT)
                } else {
                    (C_BTN_BG, C_BORDER, C_TEXT)
                };
                draw_pill(
                    mem_dc,
                    btn.rect,
                    &btn.label,
                    app.ui_font_small,
                    PillStyle {
                        radius: app.sc(6),
                        fill,
                        border,
                        text_color: fg,
                    },
                );
            }
        }
    }

    // 4. Preview navigation readout ("Page 1 of 2" / "Pages 1–2 of 5") + paper orientation badge.
    if let (Some(prev_b), Some(next_b)) = (
        app.buttons.iter().find(|b| b.id == ButtonId::PpPrev),
        app.buttons.iter().find(|b| b.id == ButtonId::PpNext),
    ) {
        let nav_text = if sel_pages.is_empty() {
            "No pages".to_string()
        } else if pp.spread == PreviewSpread::TwoUp && pp.preview_pos + 1 < sel_pages.len() {
            format!(
                "Pages {}\u{2013}{} of {}",
                sel_pages[pp.preview_pos] + 1,
                sel_pages[pp.preview_pos + 1] + 1,
                sel_pages.len()
            )
        } else {
            format!(
                "Page {} of {}",
                sel_pages[pp.preview_pos.min(sel_pages.len() - 1)] + 1,
                sel_pages.len()
            )
        };
        draw_label(
            mem_dc,
            RECT {
                left: prev_b.rect.right,
                top: 0,
                right: next_b.rect.left,
                bottom: bar_h,
            },
            &nav_text,
            app.ui_font_bold,
            C_TEXT,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
    }

    let first_idx = sel_pages.get(pp.preview_pos).copied().unwrap_or(0);
    let orient = app
        .state
        .doc
        .pages
        .get(first_idx)
        .map(|p| {
            if p.size.width.0 > p.size.height.0 {
                "Landscape"
            } else {
                "Portrait"
            }
        })
        .unwrap_or("Portrait");
    let mode_tag = if pp.grayscale {
        "  \u{00B7}  Grayscale"
    } else {
        ""
    };
    let badge = format!(
        "{}  \u{00B7}  {}{mode_tag}",
        app.state.paper_label(),
        orient
    );
    draw_label(
        mem_dc,
        RECT {
            left: panel_w + app.sc(12),
            top: 0,
            right: cw - app.sc(14),
            bottom: bar_h,
        },
        &badge,
        app.ui_font_small,
        if pp.grayscale { C_AMBER } else { C_MUTED },
        DT_RIGHT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );

    // 5. Render the live WYSIWYG paper sheet(s) in the preview stage!
    if sel_pages.is_empty() {
        return;
    }
    let stage_pad = app.sc(28);
    let stage_l = panel_w + stage_pad;
    let stage_t = bar_h + stage_pad;
    let stage_w = (cw - panel_w - 2 * stage_pad).max(60);
    let stage_h = (ch - bar_h - 2 * stage_pad - app.sc(22)).max(60);

    let pages_to_show: Vec<usize> = match pp.spread {
        PreviewSpread::OneUp => vec![sel_pages[pp.preview_pos.min(sel_pages.len() - 1)]],
        PreviewSpread::TwoUp => {
            let mut v = vec![sel_pages[pp.preview_pos.min(sel_pages.len() - 1)]];
            if pp.preview_pos + 1 < sel_pages.len() {
                v.push(sel_pages[pp.preview_pos + 1]);
            }
            v
        }
    };

    if pages_to_show.len() == 1 {
        paint_preview_sheet(
            mem_dc,
            app,
            pages_to_show[0],
            RECT {
                left: stage_l,
                top: stage_t,
                right: stage_l + stage_w,
                bottom: stage_t + stage_h,
            },
            pp.grayscale,
            pp.show_margins,
        );
    } else {
        let spread_gap = app.sc(20);
        let each_w = ((stage_w - spread_gap) / 2).max(40);
        for (i, &pidx) in pages_to_show.iter().enumerate() {
            let slot_l = stage_l + i as i32 * (each_w + spread_gap);
            paint_preview_sheet(
                mem_dc,
                app,
                pidx,
                RECT {
                    left: slot_l,
                    top: stage_t,
                    right: slot_l + each_w,
                    bottom: stage_t + stage_h,
                },
                pp.grayscale,
                pp.show_margins,
            );
        }
    }

    // 6. Floating Printer Dropdown Popover Menu (painted last so it layers cleanly above controls).
    if pp.printer_dropdown_open && !pp.printers.is_empty() {
        let menu_btns: Vec<UiButton> = app
            .buttons
            .iter()
            .filter(|b| {
                matches!(
                    b.id,
                    ButtonId::PpSelectPrinter(_)
                        | ButtonId::PpPrinterPrev
                        | ButtonId::PpPrinterNext
                )
            })
            .cloned()
            .collect();
        if let (Some(first), Some(last)) = (menu_btns.first(), menu_btns.last()) {
            let menu_pad = app.sc(4);
            let menu_rect = RECT {
                left: pad,
                top: first.rect.top - menu_pad,
                right: panel_w - pad,
                bottom: last.rect.bottom + menu_pad,
            };
            let sh = app.sc(6);
            fill_solid(
                mem_dc,
                RECT {
                    left: menu_rect.left + sh,
                    top: menu_rect.top + sh,
                    right: menu_rect.right + sh,
                    bottom: menu_rect.bottom + sh,
                },
                C_SHADOW,
            );
            draw_pill(
                mem_dc,
                menu_rect,
                "",
                app.ui_font,
                PillStyle {
                    radius: app.sc(8),
                    fill: C_TOOLBAR_BG,
                    border: C_ACCENT,
                    text_color: C_TEXT,
                },
            );
            for btn in &menu_btns {
                let hovered = app.hovered_btn == Some(btn.id);
                match btn.id {
                    ButtonId::PpSelectPrinter(idx) => {
                        let (fill, border) = if btn.active {
                            (C_ACCENT_DARK, C_ACCENT)
                        } else if hovered {
                            (C_BTN_HOVER, C_BORDER)
                        } else {
                            (C_TOOLBAR_BG, C_TOOLBAR_BG)
                        };
                        draw_pill(
                            mem_dc,
                            btn.rect,
                            "",
                            app.ui_font,
                            PillStyle {
                                radius: app.sc(5),
                                fill,
                                border,
                                text_color: C_TEXT,
                            },
                        );
                        let chk_w = app.sc(18);
                        if btn.active {
                            draw_label(
                                mem_dc,
                                RECT {
                                    left: btn.rect.left + app.sc(4),
                                    top: btn.rect.top,
                                    right: btn.rect.left + chk_w + app.sc(4),
                                    bottom: btn.rect.bottom,
                                },
                                "\u{2713}",
                                app.ui_font_bold,
                                C_CYAN,
                                DT_CENTER | DT_VCENTER | DT_SINGLELINE,
                            );
                        }
                        let inner_l = btn.rect.left + chk_w + app.sc(6);
                        let inner_r = btn.rect.right - app.sc(8);
                        let mid_y = btn.rect.top + app.sc(19);
                        draw_label(
                            mem_dc,
                            RECT {
                                left: inner_l,
                                top: btn.rect.top + app.sc(2),
                                right: inner_r,
                                bottom: mid_y,
                            },
                            &btn.label,
                            if btn.active {
                                app.ui_font_bold
                            } else {
                                app.ui_font_small
                            },
                            C_TEXT,
                            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
                        );
                        if let Some(pr) = pp.printers.get(idx) {
                            let sub = if pr.is_default {
                                format!("Default  \u{00B7}  {}", pr.driver)
                            } else {
                                pr.driver.clone()
                            };
                            draw_label(
                                mem_dc,
                                RECT {
                                    left: inner_l,
                                    top: mid_y,
                                    right: inner_r,
                                    bottom: btn.rect.bottom - app.sc(2),
                                },
                                &sub,
                                app.ui_font_small,
                                if btn.active { C_CYAN } else { C_MUTED },
                                DT_LEFT
                                    | DT_VCENTER
                                    | DT_SINGLELINE
                                    | DT_END_ELLIPSIS
                                    | DT_NOPREFIX,
                            );
                        }
                    }
                    _ => {
                        let fill = if hovered { C_BTN_HOVER } else { C_BTN_BG };
                        draw_pill(
                            mem_dc,
                            btn.rect,
                            &btn.label,
                            app.ui_font_small,
                            PillStyle {
                                radius: app.sc(5),
                                fill,
                                border: C_BORDER,
                                text_color: C_TEXT,
                            },
                        );
                    }
                }
            }
        }
    }
}

fn paint_preview_sheet(
    mem_dc: HDC,
    app: &mut WindowApp,
    page_index: usize,
    slot: RECT,
    grayscale: bool,
    show_margins: bool,
) {
    let Some(page) = app.state.doc.pages.get(page_index).cloned() else {
        return;
    };
    let page_w_in = (page.size.width.0.max(1) as f64) / 1440.0;
    let page_h_in = (page.size.height.0.max(1) as f64) / 1440.0;
    let slot_w = (slot.right - slot.left).max(20) as f64;
    let slot_h = (slot.bottom - slot.top).max(20) as f64;
    let dpi_f = (slot_w / page_w_in).min(slot_h / page_h_in).max(24.0);
    let dpi = dpi_f.round() as u32;
    let sheet_w = (page_w_in * dpi as f64).round() as i32;
    let sheet_h = (page_h_in * dpi as f64).round() as i32;
    let sheet_x = slot.left + (slot.right - slot.left - sheet_w) / 2;
    let sheet_y = slot.top + (slot.bottom - slot.top - sheet_h) / 2;

    // Drop shadow + crisp white paper sheet.
    let sh = app.sc(6);
    fill_solid(
        mem_dc,
        RECT {
            left: sheet_x + sh,
            top: sheet_y + sh,
            right: sheet_x + sheet_w + sh,
            bottom: sheet_y + sheet_h + sh,
        },
        C_SHADOW,
    );
    fill_solid(
        mem_dc,
        RECT {
            left: sheet_x,
            top: sheet_y,
            right: sheet_x + sheet_w,
            bottom: sheet_y + sheet_h,
        },
        C_PAPER,
    );

    if grayscale {
        let render_dpi = dpi.clamp(72, 180);
        if let Some(cached) = app.get_or_build_gray_page(page_index, render_dpi) {
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: cached.width as i32,
                    biHeight: -(cached.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            unsafe {
                StretchDIBits(
                    mem_dc,
                    sheet_x,
                    sheet_y,
                    sheet_w,
                    sheet_h,
                    0,
                    0,
                    cached.width as i32,
                    cached.height as i32,
                    Some(cached.bgra.as_ptr().cast()),
                    &bmi,
                    DIB_RGB_COLORS,
                    SRCCOPY,
                );
            }
        }
    } else {
        let metrics = DeviceMetrics {
            dpi_x: dpi,
            dpi_y: dpi,
            offset_x: -sheet_x,
            offset_y: -sheet_y,
        };
        let saved_dc = unsafe { SaveDC(mem_dc) };
        paint_page_to_hdc(mem_dc, &page, &app.state.doc.assets, metrics);
        if saved_dc != 0 {
            unsafe {
                let _ = RestoreDC(mem_dc, saved_dc);
            }
        }
    }

    // Optional dashed printable-margin guide overlay.
    if show_margins {
        let mx_tw = if page.origin.x.0 > 0 {
            page.origin.x.0
        } else {
            360
        };
        let my_tw = if page.origin.y.0 > 0 {
            page.origin.y.0
        } else {
            360
        };
        let mx_px = ((mx_tw as f64 / 1440.0) * dpi as f64).round() as i32;
        let my_px = ((my_tw as f64 / 1440.0) * dpi as f64).round() as i32;
        if sheet_w > 2 * mx_px + 8 && sheet_h > 2 * my_px + 8 {
            draw_dashed_outline_box(
                mem_dc,
                sheet_x + mx_px,
                sheet_y + my_px,
                sheet_x + sheet_w - mx_px,
                sheet_y + sheet_h - my_px,
                rgb(0x38, 0x9b, 0xd8),
            );
        }
    }

    // Subtle caption beneath each sheet.
    draw_label(
        mem_dc,
        RECT {
            left: sheet_x,
            top: sheet_y + sheet_h + app.sc(6),
            right: sheet_x + sheet_w,
            bottom: sheet_y + sheet_h + app.sc(24),
        },
        &format!("Page {}", page_index + 1),
        app.ui_font_small,
        C_MUTED,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE,
    );
}

fn paint_help_overlay(mem_dc: HDC, app: &WindowApp, cw: i32, ch: i32) {
    let card_w = app.sc(520);
    let card_h = app.sc(390);
    let cx = cw / 2;
    let cy = ch / 2;
    let card = RECT {
        left: cx - card_w / 2,
        top: cy - card_h / 2,
        right: cx + card_w / 2,
        bottom: cy + card_h / 2,
    };
    let sh = app.sc(10);
    fill_solid(
        mem_dc,
        RECT {
            left: card.left + sh,
            top: card.top + sh,
            right: card.right + sh,
            bottom: card.bottom + sh,
        },
        C_SHADOW,
    );
    draw_pill(
        mem_dc,
        card,
        "",
        app.ui_font,
        PillStyle {
            radius: app.sc(12),
            fill: C_TOOLBAR_BG,
            border: C_ACCENT,
            text_color: C_TEXT,
        },
    );

    let pad = app.sc(20);
    draw_label(
        mem_dc,
        RECT {
            left: card.left + pad,
            top: card.top + app.sc(14),
            right: card.right - pad,
            bottom: card.top + app.sc(44),
        },
        "Keyboard Shortcuts & Controls",
        app.ui_font_title,
        C_TEXT,
        DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    draw_hline(
        mem_dc,
        card.left + pad,
        card.right - pad,
        card.top + app.sc(48),
        C_BORDER,
    );

    let rows: &[(&str, &str)] = &[
        ("Ctrl+O / Drop .rpt", "Open Crystal Report file"),
        ("Ctrl+S", "Export report to PDF (Save As)"),
        ("Ctrl+P", "Open interactive Print Preview"),
        ("Ctrl+F / F3 / Shift+F3", "Find text & cycle matches"),
        ("Ctrl+C", "Copy selected object text to clipboard"),
        ("Ctrl+B", "Toggle left navigation sidebar"),
        (
            "Ctrl+0 / Ctrl+1 / Ctrl+2",
            "100% / Fit Width / Fit Page zoom",
        ),
        (
            "Ctrl++ / Ctrl+- / Ctrl+Wheel",
            "Zoom in / zoom out smoothly",
        ),
        ("PgUp / PgDn / Home / End", "Navigate pages"),
        ("Click on page", "Inspect object (section, bounds, font)"),
        ("Drag on page", "Pan zoomed page smoothly"),
        ("F1 / Esc", "Toggle help / close active overlay"),
    ];
    let mut y = card.top + app.sc(58);
    let row_h = app.sc(22);
    let key_w = app.sc(195);
    for (keys, desc) in rows {
        draw_label(
            mem_dc,
            RECT {
                left: card.left + pad,
                top: y,
                right: card.left + pad + key_w,
                bottom: y + row_h,
            },
            keys,
            app.ui_font_bold,
            C_CYAN,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        draw_label(
            mem_dc,
            RECT {
                left: card.left + pad + key_w + app.sc(8),
                top: y,
                right: card.right - pad,
                bottom: y + row_h,
            },
            desc,
            app.ui_font_small,
            C_TEXT,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );
        y += row_h;
    }

    if let Some(btn) = app.buttons.iter().find(|b| b.id == ButtonId::CloseHelp) {
        let hovered = app.hovered_btn == Some(ButtonId::CloseHelp);
        let fill = if hovered {
            rgb(0x25, 0x63, 0xeb)
        } else {
            C_ACCENT
        };
        draw_pill(
            mem_dc,
            btn.rect,
            &btn.label,
            app.ui_font_bold,
            PillStyle {
                radius: app.sc(6),
                fill,
                border: fill,
                text_color: C_PAPER,
            },
        );
    }
}
