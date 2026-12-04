//! Shared Win32 GUI automation & pixel-capture harness for `rpt-viewer` integration tests.
//!
//! Spawns the real compiled `rpt-viewer.exe` binary, locates its `RptRsDesktopViewerWindow` HWND,
//! drives real Win32 mouse/keyboard/child-control messages in DPI-scaled logical coordinates,
//! captures live `PrintWindow` pixel frames, and guarantees process teardown on `Drop`.

#![cfg(windows)]
#![allow(dead_code, unsafe_code)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Once;
use std::thread;
use std::time::{Duration, Instant};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::VIRTUAL_KEY;
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowExW, GetClassNameW, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, PostMessageW, SendMessageW, WM_CLOSE, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEWHEEL, WM_SETTEXT,
};

static INIT_DPI: Once = Once::new();

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Workspace root (`C:\source\rpt-rs`).
pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("apps/")
        .parent()
        .expect("repo root")
        .to_path_buf()
}

/// Locate a `.rpt` test fixture under `tests/fixtures/reports/` if present.
pub fn fixture_path(rel: &str) -> Option<PathBuf> {
    let p = repo_root()
        .join("tests")
        .join("fixtures")
        .join("reports")
        .join(rel);
    p.is_file().then_some(p)
}

/// Captured full-DPI BGRA frame of the live `rpt-viewer.exe` window.
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl CapturedFrame {
    /// Read `(r, g, b)` at physical pixel `(x, y)`.
    pub fn rgb(&self, x: u32, y: u32) -> (u8, u8, u8) {
        let idx = ((y * self.width + x) * 4) as usize;
        (self.bgra[idx + 2], self.bgra[idx + 1], self.bgra[idx])
    }

    /// Count pixels within `tol` per channel of `(tr, tg, tb)` inside `[x0..x1) × [y0..y1)`.
    pub fn count_color_near(
        &self,
        x0: u32,
        y0: u32,
        x1: u32,
        y1: u32,
        (tr, tg, tb): (u8, u8, u8),
        tol: u8,
    ) -> usize {
        let x1 = x1.min(self.width);
        let y1 = y1.min(self.height);
        let mut n = 0usize;
        for y in y0.min(y1)..y1 {
            for x in x0.min(x1)..x1 {
                let (r, g, b) = self.rgb(x, y);
                if r.abs_diff(tr) <= tol && g.abs_diff(tg) <= tol && b.abs_diff(tb) <= tol {
                    n += 1;
                }
            }
        }
        n
    }

    /// Fraction of pixels in `[x0..x1) × [y0..y1)` that are neutral grayscale (`max-min <= 4`).
    pub fn grayscale_ratio(&self, x0: u32, y0: u32, x1: u32, y1: u32) -> f64 {
        let x1 = x1.min(self.width);
        let y1 = y1.min(self.height);
        let mut total = 0usize;
        let mut gray = 0usize;
        for y in y0.min(y1)..y1 {
            for x in x0.min(x1)..x1 {
                let (r, g, b) = self.rgb(x, y);
                let hi = r.max(g).max(b);
                let lo = r.min(g).min(b);
                if hi - lo <= 4 {
                    gray += 1;
                }
                total += 1;
            }
        }
        if total == 0 {
            1.0
        } else {
            gray as f64 / total as f64
        }
    }

    /// Save this frame as an uncompressed valid PNG file (zero extra crate dependencies).
    pub fn save_png(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let png = encode_png_rgb(self.width, self.height, &self.bgra);
        std::fs::write(path, png)
    }
}

/// Live spawned `rpt-viewer.exe` window controller with automatic teardown on `Drop`.
pub struct ViewerHarness {
    child: Child,
    pub hwnd: HWND,
    pub dpi: u32,
}

impl ViewerHarness {
    /// Launch `rpt-viewer.exe` with the given CLI arguments and wait until its main window appears.
    pub fn spawn(args: &[&str]) -> Self {
        INIT_DPI.call_once(|| unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        });

        let exe = env!("CARGO_BIN_EXE_rpt-viewer");
        let child = Command::new(exe)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn rpt-viewer.exe");
        let pid = child.id();

        let hwnd = wait_for_viewer_hwnd(pid, Duration::from_secs(8))
            .expect("RptRsDesktopViewerWindow did not appear within 8s");
        let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96);
        // Allow initial WM_PAINT + HiDPI resize to settle.
        thread::sleep(Duration::from_millis(450));
        Self { child, hwnd, dpi }
    }

    /// Convert a 96-DPI logical pixel coordinate to physical window pixels.
    pub fn sc(&self, logical: i32) -> i32 {
        (logical * self.dpi as i32 + 48) / 96
    }

    /// Read the current window title bar text.
    pub fn title(&self) -> String {
        let mut buf = [0u16; 512];
        let len = unsafe { GetWindowTextW(self.hwnd, &mut buf) }.max(0) as usize;
        String::from_utf16_lossy(&buf[..len])
    }

    /// Click a client-area position specified in 96-DPI logical pixels.
    pub fn click_logical(&self, lx: i32, ly: i32) {
        let x = self.sc(lx);
        let y = self.sc(ly);
        let lp = LPARAM(((y as isize) << 16) | ((x as isize) & 0xFFFF));
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_LBUTTONDOWN, WPARAM(1), lp);
            let _ = PostMessageW(Some(self.hwnd), WM_LBUTTONUP, WPARAM(0), lp);
        }
        thread::sleep(Duration::from_millis(260));
    }

    /// Send a virtual key press (`WM_KEYDOWN`) to the main window.
    pub fn press_key(&self, vk: VIRTUAL_KEY) {
        unsafe {
            let _ = PostMessageW(
                Some(self.hwnd),
                WM_KEYDOWN,
                WPARAM(vk.0 as usize),
                LPARAM(0),
            );
        }
        thread::sleep(Duration::from_millis(260));
    }

    /// Send a mouse wheel delta (`+120` up / `-120` down) at logical window coords `(lx, ly)`.
    pub fn scroll_wheel(&self, lx: i32, ly: i32, delta: i16) {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rc);
        }
        let sx = rc.left + self.sc(lx);
        let sy = rc.top + self.sc(ly);
        let wp = WPARAM(((delta as u16) as usize) << 16);
        let lp = LPARAM(((sy as isize) << 16) | ((sx as isize) & 0xFFFF));
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_MOUSEWHEEL, wp, lp);
        }
        thread::sleep(Duration::from_millis(220));
    }

    /// Locate the toolbar inline Find `EDIT` control and replace its text (fires `EN_CHANGE`).
    pub fn set_find_text(&self, text: &str) -> bool {
        let cls = to_wide_null("EDIT");
        let Ok(edit) =
            (unsafe { FindWindowExW(Some(self.hwnd), None, PCWSTR(cls.as_ptr()), None) })
        else {
            return false;
        };
        if edit.is_invalid() {
            return false;
        }
        let w = to_wide_null(text);
        unsafe {
            SendMessageW(
                edit,
                WM_SETTEXT,
                Some(WPARAM(0)),
                Some(LPARAM(w.as_ptr() as isize)),
            );
        }
        thread::sleep(Duration::from_millis(300));
        true
    }

    /// Capture the full rendered window via `PrintWindow(PW_RENDERFULLCONTENT)`.
    pub fn capture(&self) -> CapturedFrame {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut rc);
        }
        let w = (rc.right - rc.left).max(1) as u32;
        let h = (rc.bottom - rc.top).max(1) as u32;
        let hdc_win = unsafe { GetDC(Some(self.hwnd)) };
        let hdc_mem = unsafe { CreateCompatibleDC(Some(hdc_win)) };
        let hbmp = unsafe { CreateCompatibleBitmap(hdc_win, w as i32, h as i32) };
        let prev = unsafe { SelectObject(hdc_mem, HGDIOBJ(hbmp.0)) };
        const PW_RENDERFULLCONTENT: u32 = 2;
        unsafe {
            let _ = PrintWindow(self.hwnd, hdc_mem, PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT));
        }
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(h as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        unsafe {
            let _ = GetDIBits(
                hdc_mem,
                hbmp,
                0,
                h,
                Some(bgra.as_mut_ptr().cast()),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            let _ = SelectObject(hdc_mem, prev);
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
            let _ = DeleteDC(hdc_mem);
            let _ = ReleaseDC(Some(self.hwnd), hdc_win);
        }
        CapturedFrame {
            width: w,
            height: h,
            bgra,
        }
    }

    /// Close the viewer window gracefully via `WM_CLOSE` and assert clean exit (`0`).
    pub fn close_and_assert_clean(mut self) {
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        let deadline = Instant::now() + Duration::from_secs(4);
        while Instant::now() < deadline {
            if let Ok(Some(status)) = self.child.try_wait() {
                assert!(status.success(), "rpt-viewer exited with {status}");
                return;
            }
            thread::sleep(Duration::from_millis(50));
        }
        let _ = self.child.kill();
        panic!("rpt-viewer did not exit cleanly after WM_CLOSE");
    }
}

impl Drop for ViewerHarness {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
            thread::sleep(Duration::from_millis(150));
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

struct EnumCtx {
    pid: u32,
    found: Option<HWND>,
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = unsafe { &mut *(lparam.0 as *mut EnumCtx) };
    let mut win_pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
    }
    if win_pid == ctx.pid {
        let mut cls = [0u16; 128];
        let n = unsafe { GetClassNameW(hwnd, &mut cls) }.max(0) as usize;
        if String::from_utf16_lossy(&cls[..n]) == "RptRsDesktopViewerWindow" {
            ctx.found = Some(hwnd);
            return BOOL(0);
        }
    }
    BOOL(1)
}

fn wait_for_viewer_hwnd(pid: u32, timeout: Duration) -> Option<HWND> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let mut ctx = EnumCtx { pid, found: None };
        unsafe {
            let _ = EnumWindows(Some(enum_cb), LPARAM((&mut ctx as *mut EnumCtx) as isize));
        }
        if ctx.found.is_some() {
            return ctx.found;
        }
        thread::sleep(Duration::from_millis(100));
    }
    None
}

// ---------------------------------------------------------------------------
// Minimal zero-dependency PNG encoder (stored zlib blocks — fast & portable).
// ---------------------------------------------------------------------------

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if (crc & 1) != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn adler32(bytes: &[u8]) -> u32 {
    const MOD: u32 = 65521;
    let (mut s1, mut s2) = (1u32, 0u32);
    for &b in bytes {
        s1 = (s1 + b as u32) % MOD;
        s2 = (s2 + s1) % MOD;
    }
    (s2 << 16) | s1
}

fn png_chunk(tag: &[u8; 4], data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    let start = out.len();
    out.extend_from_slice(tag);
    out.extend_from_slice(data);
    let c = crc32(&out[start..]);
    out.extend_from_slice(&c.to_be_bytes());
}

fn encode_png_rgb(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
    let stride = (w as usize) * 3 + 1;
    let mut raw = Vec::with_capacity(stride * h as usize);
    for y in 0..h as usize {
        raw.push(0); // filter type None
        let row = &bgra[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        for px in row.as_chunks::<4>().0 {
            raw.push(px[2]);
            raw.push(px[1]);
            raw.push(px[0]);
        }
    }

    // Wrap raw scanlines in valid zlib stored blocks (RFC 1950 + RFC 1951).
    let mut zlib = Vec::with_capacity(raw.len() + 64);
    zlib.push(0x78);
    zlib.push(0x01);
    let mut off = 0usize;
    while off < raw.len() {
        let len = (raw.len() - off).min(65_535);
        let is_last = off + len >= raw.len();
        zlib.push(if is_last { 0x01 } else { 0x00 });
        let l16 = len as u16;
        zlib.extend_from_slice(&l16.to_le_bytes());
        zlib.extend_from_slice(&(!l16).to_le_bytes());
        zlib.extend_from_slice(&raw[off..off + len]);
        off += len;
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(zlib.len() + 128);
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]);
    png_chunk(b"IHDR", &ihdr, &mut out);
    png_chunk(b"IDAT", &zlib, &mut out);
    png_chunk(b"IEND", &[], &mut out);
    out
}
