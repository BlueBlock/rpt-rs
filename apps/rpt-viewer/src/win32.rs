//! Native Win32 desktop window for interactive `.rpt` page preview, zoom, scrolling, search
//! highlighting, PDF export (`Ctrl+S`), and Windows printing (`Ctrl+P`).

#![cfg(windows)]

use crate::state::{ViewerError, ViewerState};
use rpt_render_winprint::{paint_page_to_hdc, DeviceMetrics};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, GetStockObject, InvalidateRect, Rectangle,
    SelectObject, UpdateWindow, HGDIOBJ, NULL_BRUSH, PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_DOWN, VK_END, VK_ESCAPE, VK_F3, VK_HOME, VK_LEFT,
    VK_NEXT, VK_OEM_MINUS, VK_OEM_PLUS, VK_PRIOR, VK_RIGHT, VK_SHIFT, VK_UP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, MessageBoxW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowTextW, ShowWindow, TranslateMessage,
    CS_HREDRAW, CS_VREDRAW, CW_USEDEFAULT, GWLP_USERDATA, IDC_ARROW, MB_ICONERROR, MB_OK, MSG,
    SW_SHOWNORMAL, WINDOW_EX_STYLE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_PAINT, WNDCLASSEXW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
};

const CANVAS_BG: COLORREF = COLORREF(0x003A_302B); // #2b303a dark slate
const SHADOW_COLOR: COLORREF = COLORREF(0x001D_1815);
const PAPER_WHITE: COLORREF = COLORREF(0x00FF_FFFF);
const HIGHLIGHT_AMBER: COLORREF = COLORREF(0x0000_A6F5); // #f5a600 in BGR
const PAGE_MARGIN_PX: i32 = 24;

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn is_key_down(vk: VIRTUAL_KEY) -> bool {
    (unsafe { GetKeyState(vk.0 as i32) } as u16 & 0x8000) != 0
}

/// Launch the interactive Win32 report viewer window and run its message loop until closed.
///
/// # Errors
///
/// Returns [`ViewerError::Window`] if the Win32 window class cannot be registered or created.
pub fn run_window(state: ViewerState) -> Result<(), ViewerError> {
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
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(ViewerError::Window("RegisterClassExW failed".into()));
    }

    let title = to_wide_null(&state.window_title());
    let boxed = Box::new(state);
    let raw_ptr = Box::into_raw(boxed);

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1080,
            840,
            None,
            None,
            Some(hinstance),
            Some(raw_ptr.cast()),
        )
    };
    let Ok(hwnd) = hwnd else {
        // Reclaim state if CreateWindowExW failed before WM_NCCREATE attached it.
        unsafe {
            drop(Box::from_raw(raw_ptr));
        }
        return Err(ViewerError::Window("CreateWindowExW failed".into()));
    };

    // Explicitly show, paint, and focus the window so launching from a non-interactive/hidden
    // console host still brings the viewer cleanly onto the desktop.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
        let _ = UpdateWindow(hwnd);
        let _ = SetForegroundWindow(hwnd);
    }

    let mut msg = MSG::default();
    while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }

    // Reclaim the ViewerState attached via GWLP_USERDATA.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ViewerState;
    if !ptr.is_null() {
        unsafe {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
    }
    Ok(())
}

fn update_title_and_redraw(hwnd: HWND, state: &ViewerState) {
    let title = to_wide_null(&state.window_title());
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

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        if let Some(cs) = unsafe { cs.as_ref() } {
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            }
        }
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }

    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut ViewerState;
    let Some(state) = (unsafe { state_ptr.as_mut() }) else {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    };

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint_client(hwnd, state);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            if is_key_down(VK_CONTROL) {
                if delta > 0 {
                    state.zoom_in();
                } else {
                    state.zoom_out();
                }
            } else {
                state.scroll_y = (state.scroll_y - delta).max(0);
            }
            update_title_and_redraw(hwnd, state);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = VIRTUAL_KEY(wparam.0 as u16);
            let ctrl = is_key_down(VK_CONTROL);
            let shift = is_key_down(VK_SHIFT);
            match vk {
                VK_ESCAPE => unsafe { PostQuitMessage(0) },
                VK_NEXT | VK_RIGHT => {
                    state.next_page();
                    update_title_and_redraw(hwnd, state);
                }
                VK_PRIOR | VK_LEFT => {
                    state.prev_page();
                    update_title_and_redraw(hwnd, state);
                }
                VK_HOME => {
                    state.first_page();
                    update_title_and_redraw(hwnd, state);
                }
                VK_END => {
                    state.last_page();
                    update_title_and_redraw(hwnd, state);
                }
                VK_DOWN => {
                    state.scroll_y += 60;
                    update_title_and_redraw(hwnd, state);
                }
                VK_UP => {
                    state.scroll_y = (state.scroll_y - 60).max(0);
                    update_title_and_redraw(hwnd, state);
                }
                VK_F3 => {
                    if shift {
                        state.prev_match();
                    } else {
                        state.next_match();
                    }
                    update_title_and_redraw(hwnd, state);
                }
                VK_OEM_PLUS if ctrl => {
                    state.zoom_in();
                    update_title_and_redraw(hwnd, state);
                }
                VK_OEM_MINUS if ctrl => {
                    state.zoom_out();
                    update_title_and_redraw(hwnd, state);
                }
                // '0' resets zoom; 'N'/'P' navigate; Ctrl+P prints; Ctrl+S exports PDF.
                VIRTUAL_KEY(0x30) if ctrl => {
                    state.reset_zoom();
                    update_title_and_redraw(hwnd, state);
                }
                VIRTUAL_KEY(0x4E) if !ctrl => {
                    state.next_page();
                    update_title_and_redraw(hwnd, state);
                }
                VIRTUAL_KEY(0x50) if !ctrl => {
                    state.prev_page();
                    update_title_and_redraw(hwnd, state);
                }
                VIRTUAL_KEY(0x50) if ctrl => {
                    if let Err(e) = state.print_document() {
                        show_error_box(hwnd, "Print Error", &e.to_string());
                    }
                    update_title_and_redraw(hwnd, state);
                }
                VIRTUAL_KEY(0x53) if ctrl => {
                    let dest = state.default_pdf_path();
                    if let Err(e) = state.export_pdf(&dest) {
                        show_error_box(hwnd, "Export PDF Error", &e.to_string());
                    }
                    update_title_and_redraw(hwnd, state);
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

fn paint_client(hwnd: HWND, state: &mut ViewerState) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    let mut client = RECT::default();
    unsafe {
        let _ = GetClientRect(hwnd, &mut client);
    }
    let cw = (client.right - client.left).max(1);
    let ch = (client.bottom - client.top).max(1);

    // Double-buffer in an offscreen compatible DC for flicker-free scrolling & zooming.
    let mem_dc = unsafe { CreateCompatibleDC(Some(hdc)) };
    let bmp = unsafe { CreateCompatibleBitmap(hdc, cw, ch) };
    let prev_bmp = unsafe { SelectObject(mem_dc, HGDIOBJ(bmp.0)) };

    // Fill canvas background.
    let bg_brush = unsafe { CreateSolidBrush(CANVAS_BG) };
    unsafe {
        let _ = FillRect(mem_dc, &client, bg_brush);
        let _ = DeleteObject(HGDIOBJ(bg_brush.0));
    }

    if let Some(page) = state.doc.pages.get(state.page_index) {
        let dpi = state.effective_dpi();
        let page_w = ((page.size.width.0 as f64 / 1440.0) * dpi as f64).round() as i32;
        let page_h = ((page.size.height.0 as f64 / 1440.0) * dpi as f64).round() as i32;
        let max_scroll_y = (page_h + 2 * PAGE_MARGIN_PX - ch).max(0);
        state.scroll_y = state.scroll_y.clamp(0, max_scroll_y);

        let sheet_x = ((cw - page_w) / 2).max(PAGE_MARGIN_PX) - state.scroll_x;
        let sheet_y = PAGE_MARGIN_PX - state.scroll_y;

        // Drop shadow + white sheet.
        let shadow_rect = RECT {
            left: sheet_x + 6,
            top: sheet_y + 6,
            right: sheet_x + page_w + 6,
            bottom: sheet_y + page_h + 6,
        };
        let shadow_brush = unsafe { CreateSolidBrush(SHADOW_COLOR) };
        unsafe {
            let _ = FillRect(mem_dc, &shadow_rect, shadow_brush);
            let _ = DeleteObject(HGDIOBJ(shadow_brush.0));
        }
        let sheet_rect = RECT {
            left: sheet_x,
            top: sheet_y,
            right: sheet_x + page_w,
            bottom: sheet_y + page_h,
        };
        let paper_brush = unsafe { CreateSolidBrush(PAPER_WHITE) };
        unsafe {
            let _ = FillRect(mem_dc, &sheet_rect, paper_brush);
            let _ = DeleteObject(HGDIOBJ(paper_brush.0));
        }

        // Paint Page IR primitives onto the sheet.
        let metrics = DeviceMetrics {
            dpi_x: dpi,
            dpi_y: dpi,
            offset_x: -sheet_x,
            offset_y: -sheet_y,
        };
        paint_page_to_hdc(mem_dc, page, &state.doc.assets, metrics);

        // Highlight active search match if on this page.
        if let Some(m) = state.active_match_on_page() {
            let ox = page.origin.x.0;
            let oy = page.origin.y.0;
            let x0 = metrics.x_px(ox + m.bounds.left.0) - 2;
            let y0 = metrics.y_px(oy + m.bounds.top.0) - 2;
            let x1 = metrics.x_px(ox + m.bounds.left.0 + m.bounds.width.0) + 2;
            let y1 = metrics.y_px(oy + m.bounds.top.0 + m.bounds.height.0) + 2;
            let pen = unsafe { CreatePen(PS_SOLID, 2, HIGHLIGHT_AMBER) };
            let null_brush = unsafe { GetStockObject(NULL_BRUSH) };
            unsafe {
                let prev_p = SelectObject(mem_dc, HGDIOBJ(pen.0));
                let prev_b = SelectObject(mem_dc, null_brush);
                let _ = Rectangle(mem_dc, x0, y0, x1, y1);
                let _ = SelectObject(mem_dc, prev_p);
                let _ = SelectObject(mem_dc, prev_b);
                let _ = DeleteObject(HGDIOBJ(pen.0));
            }
        }
    }

    unsafe {
        let _ = BitBlt(hdc, 0, 0, cw, ch, Some(mem_dc), 0, 0, SRCCOPY);
        let _ = SelectObject(mem_dc, prev_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        let _ = EndPaint(hwnd, &ps);
    }
}
