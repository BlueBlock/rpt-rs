//! Win32 GDI page painting (`paint_page_to_hdc`) and offscreen DIB rasterization
//! (`render_page_to_rgba`), shared by the Windows print spooler backend and interactive Win32
//! window previewers.

#![cfg(windows)]

use crate::{DeviceMetrics, RgbaPage, WinPrintError};
use rpt_model::{Color, Rect};
use rpt_pages::{
    DrawOp, EllipseOp, Fill, FontSpec, HatchPattern, ImageAsset, ImageFit, ImageOp, LineOp,
    LineStyle, Page, PagedDocument, PolygonOp, RectOp, Stroke, TextRun,
};
use std::collections::BTreeMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateHatchBrush, CreatePen,
    CreateSolidBrush, DeleteDC, DeleteObject, Ellipse, ExtTextOutW, GetStockObject, LineTo,
    MoveToEx, Polygon, Polyline, Rectangle, RoundRect, SelectObject, SetBkColor, SetBkMode,
    SetTextAlign, SetTextCharacterExtra, SetTextColor, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DEFAULT_QUALITY, DIB_RGB_COLORS,
    ETO_CLIPPED, FF_DONTCARE, FW_BOLD, FW_NORMAL, HDC, HGDIOBJ, HS_BDIAGONAL, HS_CROSS,
    HS_DIAGCROSS, HS_FDIAGONAL, HS_HORIZONTAL, HS_VERTICAL, NULL_BRUSH, NULL_PEN, OPAQUE,
    OUT_TT_PRECIS, PS_DASH, PS_DOT, PS_SOLID, SRCCOPY, TA_BASELINE, TA_LEFT, TA_NOUPDATECP,
    TRANSPARENT,
};

fn colorref(c: Color) -> COLORREF {
    // Win32 COLORREF is `0x00BBGGRR`.
    COLORREF((c.r as u32) | ((c.g as u32) << 8) | ((c.b as u32) << 16))
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// RAII wrapper that restores the previous GDI object and deletes the owned one on drop.
struct ScopedGdiObj {
    hdc: HDC,
    prev: HGDIOBJ,
    owned: HGDIOBJ,
}

impl ScopedGdiObj {
    fn select(hdc: HDC, obj: HGDIOBJ) -> Option<Self> {
        if obj.is_invalid() {
            return None;
        }
        // SAFETY: `hdc` and `obj` are valid Win32 GDI handles.
        let prev = unsafe { SelectObject(hdc, obj) };
        Some(Self {
            hdc,
            prev,
            owned: obj,
        })
    }
}

impl Drop for ScopedGdiObj {
    fn drop(&mut self) {
        // SAFETY: Restores the previously selected GDI object before deleting our owned object.
        unsafe {
            let _ = SelectObject(self.hdc, self.prev);
            let _ = DeleteObject(self.owned);
        }
    }
}

/// Paint every [`DrawOp`] of `page` onto a Win32 [`HDC`] using `metrics` to map physical twips
/// (`page.origin + op_coords`) into device pixels.
///
/// Works identically for a real Windows printer DC (between `StartPage` and `EndPage`), an
/// offscreen memory DC (`CreateCompatibleDC` + `CreateDIBSection`), or a window `WM_PAINT` DC.
pub fn paint_page_to_hdc(
    hdc: HDC,
    page: &Page,
    assets: &BTreeMap<String, ImageAsset>,
    metrics: DeviceMetrics,
) {
    let ox = page.origin.x.0;
    let oy = page.origin.y.0;
    for op in &page.ops {
        match op {
            DrawOp::Rect(r) => paint_rect(hdc, r, ox, oy, metrics),
            DrawOp::Ellipse(e) => paint_ellipse(hdc, e, ox, oy, metrics),
            DrawOp::Line(l) => paint_line(hdc, l, ox, oy, metrics),
            DrawOp::Polygon(p) => paint_polygon(hdc, p, ox, oy, metrics),
            DrawOp::Image(img) => paint_image(hdc, img, assets, ox, oy, metrics),
            DrawOp::Text(t) => paint_text(hdc, t, ox, oy, metrics),
        }
    }
}

/// Rasterize page `page_index` (0-based) of `doc` into an RGBA8 pixel buffer at `dpi` using a
/// real Win32 memory `HDC` (`CreateCompatibleDC` + `CreateDIBSection`).
pub(crate) fn render_page_to_rgba(
    doc: &PagedDocument,
    page_index: usize,
    dpi: u32,
) -> Result<RgbaPage, WinPrintError> {
    let page = doc
        .pages
        .get(page_index)
        .ok_or_else(|| WinPrintError::InvalidPageRange {
            requested: page_index + 1,
            total: doc.pages.len(),
        })?;
    let dpi = dpi.max(1);
    let width = ((page.size.width.0 as f64 / 1440.0) * dpi as f64)
        .ceil()
        .max(1.0) as u32;
    let height = ((page.size.height.0 as f64 / 1440.0) * dpi as f64)
        .ceil()
        .max(1.0) as u32;

    // SAFETY: Creates a memory DC compatible with the screen.
    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return Err(WinPrintError::Gdi("CreateCompatibleDC failed".into()));
    }

    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height creates a top-down DIB.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut std::ffi::c_void = std::ptr::null_mut();
    // SAFETY: `bmi` is initialized; `bits_ptr` receives the DIB pixel buffer address.
    let hbm = unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
        .map_err(|e| {
            unsafe {
                let _ = DeleteDC(hdc);
            }
            WinPrintError::Gdi(format!("CreateDIBSection failed: {e}"))
        })?;
    if bits_ptr.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbm.0));
            let _ = DeleteDC(hdc);
        }
        return Err(WinPrintError::Gdi(
            "CreateDIBSection returned null pixel buffer".into(),
        ));
    }

    let prev_bm = unsafe { SelectObject(hdc, HGDIOBJ(hbm.0)) };

    // Fill the sheet white before painting page draw-ops.
    let white_brush = unsafe { CreateSolidBrush(COLORREF(0x00FF_FFFF)) };
    let null_pen = unsafe { GetStockObject(NULL_PEN) };
    {
        let _b = ScopedGdiObj::select(hdc, HGDIOBJ(white_brush.0));
        let prev_p = unsafe { SelectObject(hdc, null_pen) };
        unsafe {
            let _ = Rectangle(hdc, 0, 0, width as i32 + 1, height as i32 + 1);
            let _ = SelectObject(hdc, prev_p);
        }
    }

    let metrics = DeviceMetrics {
        dpi_x: dpi,
        dpi_y: dpi,
        offset_x: 0,
        offset_y: 0,
    };
    paint_page_to_hdc(hdc, page, &doc.assets, metrics);

    // Copy BGRA pixels out and convert to RGBA (opaque white background + GDI RGB writes).
    let pixel_count = (width as usize) * (height as usize);
    let bgra = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), pixel_count * 4) };
    let mut rgba = Vec::with_capacity(pixel_count * 4);
    for px in bgra.as_chunks::<4>().0 {
        rgba.push(px[2]); // R
        rgba.push(px[1]); // G
        rgba.push(px[0]); // B
        rgba.push(255); // A (GDI does not write alpha channel)
    }

    // SAFETY: Release DIB and memory DC handles cleanly.
    unsafe {
        let _ = SelectObject(hdc, prev_bm);
        let _ = DeleteObject(HGDIOBJ(hbm.0));
        let _ = DeleteDC(hdc);
    }

    Ok(RgbaPage {
        width,
        height,
        rgba,
    })
}

fn select_fill(hdc: HDC, fill: Option<&Fill>) -> (Option<ScopedGdiObj>, Option<HGDIOBJ>) {
    match fill {
        Some(Fill::Solid(c)) => {
            let b = unsafe { CreateSolidBrush(colorref(*c)) };
            (ScopedGdiObj::select(hdc, HGDIOBJ(b.0)), None)
        }
        Some(Fill::Hatch { fg, bg, pattern }) => {
            let style = match pattern {
                HatchPattern::Horizontal => HS_HORIZONTAL,
                HatchPattern::Vertical => HS_VERTICAL,
                HatchPattern::ForwardDiagonal => HS_FDIAGONAL,
                HatchPattern::BackwardDiagonal => HS_BDIAGONAL,
                HatchPattern::Cross => HS_CROSS,
                HatchPattern::DiagonalCross => HS_DIAGCROSS,
            };
            unsafe {
                let _ = SetBkMode(hdc, OPAQUE);
                let _ = SetBkColor(hdc, colorref(*bg));
            }
            let b = unsafe { CreateHatchBrush(style, colorref(*fg)) };
            (ScopedGdiObj::select(hdc, HGDIOBJ(b.0)), None)
        }
        Some(f @ Fill::LinearGradient { .. }) => {
            let b = unsafe { CreateSolidBrush(colorref(f.representative_color())) };
            (ScopedGdiObj::select(hdc, HGDIOBJ(b.0)), None)
        }
        None => {
            let null_b = unsafe { GetStockObject(NULL_BRUSH) };
            let prev = unsafe { SelectObject(hdc, null_b) };
            (None, Some(prev))
        }
    }
}

fn select_stroke(
    hdc: HDC,
    stroke: Option<Stroke>,
    metrics: DeviceMetrics,
) -> (Option<ScopedGdiObj>, Option<HGDIOBJ>) {
    match stroke {
        Some(s) => {
            let style = match s.style {
                LineStyle::Single | LineStyle::Double => PS_SOLID,
                LineStyle::Dashed => PS_DASH,
                LineStyle::Dotted => PS_DOT,
            };
            let w = metrics.scale_len_x(s.width.0).max(1);
            // GDI dashed/dotted cosmetic pens require width == 1.
            let pen_w = if matches!(s.style, LineStyle::Dashed | LineStyle::Dotted) {
                1
            } else {
                w
            };
            let p = unsafe { CreatePen(style, pen_w, colorref(s.color)) };
            (ScopedGdiObj::select(hdc, HGDIOBJ(p.0)), None)
        }
        None => {
            let null_p = unsafe { GetStockObject(NULL_PEN) };
            let prev = unsafe { SelectObject(hdc, null_p) };
            (None, Some(prev))
        }
    }
}

fn restore_stock(hdc: HDC, prev: Option<HGDIOBJ>) {
    if let Some(p) = prev {
        unsafe {
            let _ = SelectObject(hdc, p);
        }
    }
}

fn paint_rect(hdc: HDC, r: &RectOp, ox: i32, oy: i32, m: DeviceMetrics) {
    let x0 = m.x_px(ox + r.bounds.left.0);
    let y0 = m.y_px(oy + r.bounds.top.0);
    let x1 = m.x_px(ox + r.bounds.left.0 + r.bounds.width.0);
    let y1 = m.y_px(oy + r.bounds.top.0 + r.bounds.height.0);
    let (_fill_guard, prev_b) = select_fill(hdc, r.fill.as_ref());
    let (_pen_guard, prev_p) = select_stroke(hdc, r.stroke, m);
    if r.corner_radius.0 > 0 {
        let rx = m.scale_len_x(r.corner_radius.0 * 2);
        let ry = m.scale_len_y(r.corner_radius.0 * 2);
        unsafe {
            let _ = RoundRect(hdc, x0, y0, x1, y1, rx, ry);
        }
    } else {
        unsafe {
            let _ = Rectangle(hdc, x0, y0, x1, y1);
        }
    }
    restore_stock(hdc, prev_p);
    restore_stock(hdc, prev_b);
}

fn paint_ellipse(hdc: HDC, e: &EllipseOp, ox: i32, oy: i32, m: DeviceMetrics) {
    let x0 = m.x_px(ox + e.bounds.left.0);
    let y0 = m.y_px(oy + e.bounds.top.0);
    let x1 = m.x_px(ox + e.bounds.left.0 + e.bounds.width.0);
    let y1 = m.y_px(oy + e.bounds.top.0 + e.bounds.height.0);
    let (_fill_guard, prev_b) = select_fill(hdc, e.fill.as_ref());
    let (_pen_guard, prev_p) = select_stroke(hdc, e.stroke, m);
    unsafe {
        let _ = Ellipse(hdc, x0, y0, x1, y1);
    }
    restore_stock(hdc, prev_p);
    restore_stock(hdc, prev_b);
}

fn paint_line(hdc: HDC, l: &LineOp, ox: i32, oy: i32, m: DeviceMetrics) {
    let x0 = m.x_px(ox + l.from.x.0);
    let y0 = m.y_px(oy + l.from.y.0);
    let x1 = m.x_px(ox + l.to.x.0);
    let y1 = m.y_px(oy + l.to.y.0);
    let (_pen_guard, prev_p) = select_stroke(hdc, Some(l.stroke), m);
    if l.stroke.style == LineStyle::Double {
        let dx = (x1 - x0) as f64;
        let dy = (y1 - y0) as f64;
        let len = (dx * dx + dy * dy).sqrt().max(1.0);
        let gap = m.scale_len_x(l.stroke.width.0.max(15)).max(1) as f64;
        let nx = (-dy / len * gap).round() as i32;
        let ny = (dx / len * gap).round() as i32;
        unsafe {
            let _ = MoveToEx(hdc, x0 - nx, y0 - ny, None);
            let _ = LineTo(hdc, x1 - nx, y1 - ny);
            let _ = MoveToEx(hdc, x0 + nx, y0 + ny, None);
            let _ = LineTo(hdc, x1 + nx, y1 + ny);
        }
    } else {
        unsafe {
            let _ = MoveToEx(hdc, x0, y0, None);
            let _ = LineTo(hdc, x1, y1);
        }
    }
    restore_stock(hdc, prev_p);
}

fn paint_polygon(hdc: HDC, p: &PolygonOp, ox: i32, oy: i32, m: DeviceMetrics) {
    if p.points.len() < 2 {
        return;
    }
    let pts: Vec<POINT> = p
        .points
        .iter()
        .map(|pt| POINT {
            x: m.x_px(ox + pt.x.0),
            y: m.y_px(oy + pt.y.0),
        })
        .collect();
    if p.closed {
        let (_fill_guard, prev_b) = select_fill(hdc, p.fill.as_ref());
        let (_pen_guard, prev_p) = select_stroke(hdc, p.stroke, m);
        unsafe {
            let _ = Polygon(hdc, &pts);
        }
        restore_stock(hdc, prev_p);
        restore_stock(hdc, prev_b);
    } else {
        let (_pen_guard, prev_p) = select_stroke(hdc, p.stroke, m);
        unsafe {
            let _ = Polyline(hdc, &pts);
        }
        restore_stock(hdc, prev_p);
    }
}

fn paint_image(
    hdc: HDC,
    img: &ImageOp,
    assets: &BTreeMap<String, ImageAsset>,
    ox: i32,
    oy: i32,
    m: DeviceMetrics,
) {
    let Some(asset) = assets.get(&img.image_id) else {
        return;
    };
    let Some((rgba, src_w, src_h)) = rpt_render_util::decode_bmp_rgba(&asset.bytes) else {
        return;
    };
    if src_w == 0 || src_h == 0 {
        return;
    }

    let box_rect = fit_image_rect(img.bounds, src_w, src_h, img.fit);
    let dst_x = m.x_px(ox + box_rect.left.0);
    let dst_y = m.y_px(oy + box_rect.top.0);
    let dst_w = m.scale_len_x(box_rect.width.0).max(1);
    let dst_h = m.scale_len_y(box_rect.height.0).max(1);

    let mut bgra = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        bgra.push(px[2]);
        bgra.push(px[1]);
        bgra.push(px[0]);
        bgra.push(px[3]);
    }
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: src_w as i32,
            biHeight: -(src_h as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    unsafe {
        let _ = StretchDIBits(
            hdc,
            dst_x,
            dst_y,
            dst_w,
            dst_h,
            0,
            0,
            src_w as i32,
            src_h as i32,
            Some(bgra.as_ptr().cast()),
            &bmi,
            DIB_RGB_COLORS,
            SRCCOPY,
        );
    }
}

fn fit_image_rect(bounds: Rect, src_w: u32, src_h: u32, fit: ImageFit) -> Rect {
    if fit == ImageFit::Fill || bounds.width.0 <= 0 || bounds.height.0 <= 0 {
        return bounds;
    }
    let bw = bounds.width.0 as f64;
    let bh = bounds.height.0 as f64;
    let scale = (bw / src_w as f64).min(bh / src_h as f64);
    let w = (src_w as f64 * scale).round() as i32;
    let h = (src_h as f64 * scale).round() as i32;
    Rect {
        left: rpt_model::Twips(bounds.left.0 + (bounds.width.0 - w) / 2),
        top: rpt_model::Twips(bounds.top.0 + (bounds.height.0 - h) / 2),
        width: rpt_model::Twips(w),
        height: rpt_model::Twips(h),
    }
}

fn create_gdi_font(font: &FontSpec, rotation_deg: f32, dpi_y: u32) -> HGDIOBJ {
    let height = -((font.size_pt.max(1.0) as f64 / 72.0) * dpi_y as f64).round() as i32;
    let esc = (rotation_deg * 10.0).round() as i32;
    let weight = if font.bold { FW_BOLD.0 } else { FW_NORMAL.0 } as i32;
    let family = if font.family.trim().is_empty() {
        "Arial"
    } else {
        font.family.as_str()
    };
    let wide_face = to_wide_null(family);
    let hfont = unsafe {
        CreateFontW(
            height,
            0,
            esc,
            esc,
            weight,
            u32::from(font.italic),
            u32::from(font.underline),
            u32::from(font.strikethrough),
            DEFAULT_CHARSET,
            OUT_TT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            DEFAULT_QUALITY,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(wide_face.as_ptr()),
        )
    };
    HGDIOBJ(hfont.0)
}

fn paint_text(hdc: HDC, run: &TextRun, ox: i32, oy: i32, m: DeviceMetrics) {
    if run.text.is_empty() {
        return;
    }
    let hfont = create_gdi_font(&run.font, run.rotation, m.dpi_y);
    let _font_guard = ScopedGdiObj::select(hdc, hfont);

    let advance_tw = run
        .metrics
        .map(|tm| tm.advance.0 as f64)
        .unwrap_or_else(|| run.bounds.width.0 as f64);
    let baseline_tw = rpt_render_util::baseline_offset_twips(run);
    let draw_x_tw = rpt_render_util::aligned_x(
        run.align,
        run.bounds.left.0 as f64,
        run.bounds.width.0 as f64,
        advance_tw,
    );
    let draw_x = m.x_px(ox + draw_x_tw.round() as i32);
    let draw_y = m.y_px(oy + run.bounds.top.0 + baseline_tw.round() as i32);

    let clip_rect = RECT {
        left: m.x_px(ox + run.bounds.left.0),
        top: m.y_px(oy + run.bounds.top.0),
        right: m.x_px(ox + run.bounds.left.0 + run.bounds.width.0),
        bottom: m.y_px(oy + run.bounds.top.0 + run.bounds.height.0),
    };
    let use_clip = run.rotation.abs() < 0.01 && run.bounds.width.0 > 0 && run.bounds.height.0 > 0;
    let flags = if use_clip {
        ETO_CLIPPED
    } else {
        Default::default()
    };

    let wide: Vec<u16> = run.text.encode_utf16().collect();
    unsafe {
        let _ = SetBkMode(hdc, TRANSPARENT);
        let _ = SetTextColor(hdc, colorref(run.color));
        let _ = SetTextAlign(hdc, TA_LEFT | TA_BASELINE | TA_NOUPDATECP);
        let prev_extra = if run.character_spacing.0 != 0 {
            Some(SetTextCharacterExtra(
                hdc,
                m.scale_len_x(run.character_spacing.0),
            ))
        } else {
            None
        };
        let _ = ExtTextOutW(
            hdc,
            draw_x,
            draw_y,
            flags,
            use_clip.then_some(&clip_rect as *const RECT),
            PCWSTR(wide.as_ptr()),
            wide.len() as u32,
            None,
        );
        if let Some(prev) = prev_extra {
            let _ = SetTextCharacterExtra(hdc, prev);
        }
    }
}
