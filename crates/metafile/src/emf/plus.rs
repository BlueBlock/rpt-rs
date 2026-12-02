//! EMF+ (GDI+) record playback inside `EMR_COMMENT` blocks ([MS-EMFPLUS]).
//!
//! When an EMF stream carries `"EMF+"` comment blocks, [`PlusPlayer`] decodes the embedded GDI+
//! record stream — maintaining its own 64-slot object table, world/page transforms, and
//! `Save`/`Restore` stack — and emits primitives directly through the caller's [`MetafileSink`].
//! In dual-mode streams (`EmfPlusDual`, where legacy GDI drawing records mirror the EMF+ records),
//! the player tracks whether EMF+ is active so the enclosing EMF parser skips duplicate GDI drawing
//! until `EmfPlusEndOfFile` or `EmfPlusGetDC`.
//!
//! Unrecognized EMF+ drawing records or malformed `"EMF+"` comments still report
//! [`Feature::EmfPlus`] through [`MetafileSink::unsupported`] so consumers can flag partial output.
//!
//! [MS-EMFPLUS]: https://learn.microsoft.com/openspecs/windows_protocols/ms-emfplus/

use crate::emf::dc::Matrix;
use crate::reader::{f32_at, i16_at, i32_at, u16_at, u32_at};
use crate::{
    Bitmap, BitmapFormat, Brush, Color, Feature, Font, GraphicsState, MetafileSink, Pen, PenStyle,
    Point, Rect,
};

// EMF+ record types ([MS-EMFPLUS] §2.1.1.1).
const EMFPLUS_HEADER: u16 = 0x4001;
const EMFPLUS_ENDOFFILE: u16 = 0x4002;
const EMFPLUS_COMMENT: u16 = 0x4003;
const EMFPLUS_GETDC: u16 = 0x4004;
const EMFPLUS_OBJECT: u16 = 0x4008;
const EMFPLUS_CLEAR: u16 = 0x4009;
const EMFPLUS_FILLRECTS: u16 = 0x400A;
const EMFPLUS_DRAWRECTS: u16 = 0x400B;
const EMFPLUS_FILLPOLYGON: u16 = 0x400C;
const EMFPLUS_DRAWLINES: u16 = 0x400D;
const EMFPLUS_FILLELLIPSE: u16 = 0x400E;
const EMFPLUS_DRAWELLIPSE: u16 = 0x400F;
const EMFPLUS_FILLPATH: u16 = 0x4014;
const EMFPLUS_DRAWPATH: u16 = 0x4015;
const EMFPLUS_DRAWIMAGE: u16 = 0x401A;
const EMFPLUS_DRAWSTRING: u16 = 0x401C;
const EMFPLUS_SETRENDERINGORIGIN: u16 = 0x401D;
const EMFPLUS_SETANTIALIASMODE: u16 = 0x401E;
const EMFPLUS_SETTEXTRENDERINGHINT: u16 = 0x401F;
const EMFPLUS_SETTEXTCONTRAST: u16 = 0x4020;
const EMFPLUS_SETINTERPOLATIONMODE: u16 = 0x4021;
const EMFPLUS_SETPIXELOFFSETMODE: u16 = 0x4022;
const EMFPLUS_SETCOMPOSITINGMODE: u16 = 0x4023;
const EMFPLUS_SETCOMPOSITINGQUALITY: u16 = 0x4024;
const EMFPLUS_SAVE: u16 = 0x4025;
const EMFPLUS_RESTORE: u16 = 0x4026;
const EMFPLUS_BEGINCONTAINER_NOPARAMS: u16 = 0x4028;
const EMFPLUS_ENDCONTAINER: u16 = 0x4029;
const EMFPLUS_SETWORLDTRANSFORM: u16 = 0x402A;
const EMFPLUS_RESETWORLDTRANSFORM: u16 = 0x402B;
const EMFPLUS_MULTIPLYWORLDTRANSFORM: u16 = 0x402C;
const EMFPLUS_TRANSLATEWORLDTRANSFORM: u16 = 0x402D;
const EMFPLUS_SCALEWORLDTRANSFORM: u16 = 0x402E;
const EMFPLUS_ROTATEWORLDTRANSFORM: u16 = 0x402F;
const EMFPLUS_SETPAGETRANSFORM: u16 = 0x4030;
const EMFPLUS_RESETCLIP: u16 = 0x4031;
const EMFPLUS_SETCLIPRECT: u16 = 0x4032;
const EMFPLUS_SETCLIPPATH: u16 = 0x4033;
const EMFPLUS_SETCLIPREGION: u16 = 0x4034;
const EMFPLUS_OFFSETCLIP: u16 = 0x4035;
const EMFPLUS_DRAWDRIVERSTRING: u16 = 0x4036;

// Object types in `EmfPlusObject` (`(flags >> 8) & 0x7F`).
const OBJ_BRUSH: u16 = 0x01;
const OBJ_PEN: u16 = 0x02;
const OBJ_PATH: u16 = 0x03;
const OBJ_REGION: u16 = 0x04;
const OBJ_IMAGE: u16 = 0x05;
const OBJ_FONT: u16 = 0x06;
const OBJ_STRINGFORMAT: u16 = 0x07;
const OBJ_IMAGEATTRIBUTES: u16 = 0x08;

// Common EMF+ record flag masks.
const FLAG_INLINE_COLOR: u16 = 0x8000;
const FLAG_CONTINUATION: u16 = 0x8000;
const FLAG_COMPRESSED: u16 = 0x4000;
const FLAG_POST_MULTIPLY: u16 = 0x2000;
const FLAG_CLOSED_LINES: u16 = 0x2000;

/// Cubic Bézier flattening step count (matches EMF).
const BEZIER_STEPS: usize = 24;

/// A flattened EMF+ path subpath.
#[derive(Clone, Debug)]
struct Subpath {
    points: Vec<(f64, f64)>,
    closed: bool,
}

/// One entry in the 64-slot EMF+ object table.
#[derive(Clone, Debug)]
enum PlusObject {
    Brush(Option<Brush>),
    Pen(Option<Pen>),
    Path(Vec<Subpath>),
    Font(Font),
    Image(Option<Bitmap>),
    Other,
}

/// Pending multi-record `EmfPlusObject` continuation buffer.
struct ContinuedObject {
    id: usize,
    obj_type: u16,
    total_size: usize,
    data: Vec<u8>,
}

/// Saved EMF+ graphics state (`Save`/`Restore` and `BeginContainer`/`EndContainer`).
#[derive(Clone, Debug)]
struct SavedState {
    stack_id: u32,
    world: Matrix,
    page_scale: f64,
}

/// Stateful EMF+ player attached to one EMF parse pass.
pub(crate) struct PlusPlayer {
    bounds: Rect,
    objects: Vec<Option<PlusObject>>,
    world: Matrix,
    page_scale: f64,
    saved: Vec<SavedState>,
    continued: Option<ContinuedObject>,
    /// True once `EmfPlusHeader` has been seen and until `EmfPlusEndOfFile` (or `EmfPlusGetDC`).
    active: bool,
    /// True when `EmfPlusHeader` declared `EmfPlusDual` (legacy GDI drawing mirrors EMF+).
    dual: bool,
    /// Temporarily yields to GDI drawing after `EmfPlusGetDC` until the next EMF+ record.
    gdi_escape: bool,
}

impl PlusPlayer {
    /// Create a fresh EMF+ player bounded by the enclosing EMF's `rclBounds`.
    pub(crate) fn new(bounds: Rect) -> PlusPlayer {
        PlusPlayer {
            bounds,
            objects: vec![None; 64],
            world: Matrix::IDENTITY,
            page_scale: 1.0,
            saved: Vec::new(),
            continued: None,
            active: false,
            dual: false,
            gdi_escape: false,
        }
    }

    /// Whether the enclosing EMF parser should skip legacy GDI drawing records because this is an
    /// active `EmfPlusDual` stream (and not inside an `EmfPlusGetDC` escape).
    pub(crate) fn suppress_gdi(&self) -> bool {
        self.active && self.dual && !self.gdi_escape
    }

    /// Play an `"EMF+"` comment payload (bytes *after* the 4-byte `"EMF+"` tag).
    pub(crate) fn play_comment<S: MetafileSink>(&mut self, payload: &[u8], sink: &mut S) {
        if payload.len() < 12 {
            sink.unsupported(Feature::EmfPlus);
            return;
        }
        self.gdi_escape = false;
        let mut pos = 0usize;
        let mut parsed_any = false;
        let mut hit_unsupported = false;
        while pos + 12 <= payload.len() {
            let Some(rtype) = u16_at(payload, pos) else {
                break;
            };
            let Some(flags) = u16_at(payload, pos + 2) else {
                break;
            };
            let Some(size) = u32_at(payload, pos + 4).map(|v| v as usize) else {
                break;
            };
            let Some(data_size) = u32_at(payload, pos + 8).map(|v| v as usize) else {
                break;
            };
            if size < 12 || data_size > size - 12 {
                hit_unsupported = true;
                break;
            }
            let Some(end) = pos.checked_add(size) else {
                hit_unsupported = true;
                break;
            };
            let Some(data) = payload.get(pos + 12..pos + 12 + data_size) else {
                hit_unsupported = true;
                break;
            };
            if end > payload.len() {
                hit_unsupported = true;
                break;
            }
            parsed_any = true;
            if !self.decode_record(rtype, flags, data, sink) {
                hit_unsupported = true;
            }
            pos = end;
        }
        if !parsed_any || hit_unsupported {
            sink.unsupported(Feature::EmfPlus);
        }
    }

    /// Effective transform: world transform scaled by `page_scale`.
    fn ctm(&self) -> Matrix {
        if (self.page_scale - 1.0).abs() < f64::EPSILON {
            self.world
        } else {
            self.world.then(&Matrix::scale_translate(
                self.page_scale,
                self.page_scale,
                0.0,
                0.0,
            ))
        }
    }

    fn map(&self, x: f64, y: f64) -> Point {
        self.ctm().apply(x, y)
    }

    fn map_rect(&self, r: Rect) -> Rect {
        Rect::from_corners(self.map(r.left, r.top), self.map(r.right, r.bottom))
    }

    fn resolve_brush(&self, flags: u16, id_or_argb: u32) -> Option<Brush> {
        if flags & FLAG_INLINE_COLOR != 0 {
            brush_from_argb(id_or_argb)
        } else {
            match self.objects.get((id_or_argb & 0x3F) as usize) {
                Some(Some(PlusObject::Brush(b))) => *b,
                _ => None,
            }
        }
    }

    fn resolve_pen(&self, id: usize) -> Option<Pen> {
        let scale = self.ctm().mean_scale();
        match self.objects.get(id & 0x3F) {
            Some(Some(PlusObject::Pen(Some(p)))) => Some(Pen {
                width: if p.width == 0.0 { 0.0 } else { p.width * scale },
                ..*p
            }),
            _ => None,
        }
    }

    fn resolve_font(&self, id: usize) -> Font {
        match self.objects.get(id & 0x3F) {
            Some(Some(PlusObject::Font(f))) => f.clone(),
            _ => Font::default(),
        }
    }

    fn apply_world(&mut self, m: Matrix, flags: u16) {
        self.world = if flags & FLAG_POST_MULTIPLY != 0 {
            self.world.then(&m)
        } else {
            m.then(&self.world)
        };
    }

    /// Decode one EMF+ record. Returns `true` if handled (or harmlessly skipped), `false` if the
    /// record is an unsupported EMF+ drawing construct that should report [`Feature::EmfPlus`].
    fn decode_record<S: MetafileSink>(
        &mut self,
        rtype: u16,
        flags: u16,
        data: &[u8],
        sink: &mut S,
    ) -> bool {
        match rtype {
            EMFPLUS_HEADER => {
                self.active = true;
                self.dual = (flags & 0x0001) != 0;
                true
            }
            EMFPLUS_ENDOFFILE => {
                self.active = false;
                true
            }
            EMFPLUS_GETDC => {
                self.gdi_escape = true;
                true
            }
            EMFPLUS_OBJECT => {
                self.handle_object(flags, data);
                true
            }
            EMFPLUS_CLEAR => {
                if let Some(argb) = u32_at(data, 0) {
                    if let Some(brush) = brush_from_argb(argb) {
                        let font = Font::default();
                        let state = GraphicsState {
                            pen: None,
                            brush: Some(brush),
                            font: &font,
                            text_color: Color::BLACK,
                        };
                        sink.rectangle(self.bounds, &state);
                    }
                }
                true
            }
            EMFPLUS_FILLRECTS => {
                if let (Some(brush_val), Some(count)) = (u32_at(data, 0), u32_at(data, 4)) {
                    let brush = self.resolve_brush(flags, brush_val);
                    let font = Font::default();
                    let state = GraphicsState {
                        pen: None,
                        brush,
                        font: &font,
                        text_color: Color::BLACK,
                    };
                    let compressed = flags & FLAG_COMPRESSED != 0;
                    let stride = if compressed { 8 } else { 16 };
                    for i in 0..count as usize {
                        let Some(off) = 8usize.checked_add(i.saturating_mul(stride)) else {
                            break;
                        };
                        let Some(r) = read_rect(data, off, compressed) else {
                            break;
                        };
                        sink.rectangle(self.map_rect(r), &state);
                    }
                }
                true
            }
            EMFPLUS_DRAWRECTS => {
                if let Some(count) = u32_at(data, 0) {
                    let pen = self.resolve_pen((flags & 0xFF) as usize);
                    let font = Font::default();
                    let state = GraphicsState {
                        pen,
                        brush: None,
                        font: &font,
                        text_color: Color::BLACK,
                    };
                    let compressed = flags & FLAG_COMPRESSED != 0;
                    let stride = if compressed { 8 } else { 16 };
                    for i in 0..count as usize {
                        let Some(off) = 4usize.checked_add(i.saturating_mul(stride)) else {
                            break;
                        };
                        let Some(r) = read_rect(data, off, compressed) else {
                            break;
                        };
                        sink.rectangle(self.map_rect(r), &state);
                    }
                }
                true
            }
            EMFPLUS_FILLPOLYGON => {
                if let (Some(brush_val), Some(count)) = (u32_at(data, 0), u32_at(data, 4)) {
                    let compressed = flags & FLAG_COMPRESSED != 0;
                    if let Some(pts) = self.read_points(data, 8, count as usize, compressed) {
                        if !pts.is_empty() {
                            let font = Font::default();
                            let state = GraphicsState {
                                pen: None,
                                brush: self.resolve_brush(flags, brush_val),
                                font: &font,
                                text_color: Color::BLACK,
                            };
                            sink.polygon(&pts, &state);
                        }
                    }
                }
                true
            }
            EMFPLUS_DRAWLINES => {
                if let Some(count) = u32_at(data, 0) {
                    let compressed = flags & FLAG_COMPRESSED != 0;
                    if let Some(pts) = self.read_points(data, 4, count as usize, compressed) {
                        if !pts.is_empty() {
                            let font = Font::default();
                            let state = GraphicsState {
                                pen: self.resolve_pen((flags & 0xFF) as usize),
                                brush: None,
                                font: &font,
                                text_color: Color::BLACK,
                            };
                            if flags & FLAG_CLOSED_LINES != 0 {
                                sink.polygon(&pts, &state);
                            } else {
                                sink.polyline(&pts, &state);
                            }
                        }
                    }
                }
                true
            }
            EMFPLUS_FILLELLIPSE => {
                if let Some(brush_val) = u32_at(data, 0) {
                    let compressed = flags & FLAG_COMPRESSED != 0;
                    if let Some(r) = read_rect(data, 4, compressed) {
                        let font = Font::default();
                        let state = GraphicsState {
                            pen: None,
                            brush: self.resolve_brush(flags, brush_val),
                            font: &font,
                            text_color: Color::BLACK,
                        };
                        sink.ellipse(self.map_rect(r), &state);
                    }
                }
                true
            }
            EMFPLUS_DRAWELLIPSE => {
                let compressed = flags & FLAG_COMPRESSED != 0;
                if let Some(r) = read_rect(data, 0, compressed) {
                    let font = Font::default();
                    let state = GraphicsState {
                        pen: self.resolve_pen((flags & 0xFF) as usize),
                        brush: None,
                        font: &font,
                        text_color: Color::BLACK,
                    };
                    sink.ellipse(self.map_rect(r), &state);
                }
                true
            }
            EMFPLUS_FILLPATH => {
                let path_id = (flags & 0xFF) as usize;
                if let Some(brush_val) = u32_at(data, 0) {
                    let brush = self.resolve_brush(flags, brush_val);
                    if let Some(Some(PlusObject::Path(subpaths))) = self.objects.get(path_id & 0x3F)
                    {
                        let font = Font::default();
                        let state = GraphicsState {
                            pen: None,
                            brush,
                            font: &font,
                            text_color: Color::BLACK,
                        };
                        for sp in subpaths {
                            let pts: Vec<Point> =
                                sp.points.iter().map(|&(x, y)| self.map(x, y)).collect();
                            if !pts.is_empty() {
                                sink.polygon(&pts, &state);
                            }
                        }
                    }
                }
                true
            }
            EMFPLUS_DRAWPATH => {
                let path_id = (flags & 0xFF) as usize;
                if let Some(pen_id) = u32_at(data, 0) {
                    let pen = self.resolve_pen(pen_id as usize);
                    if let Some(Some(PlusObject::Path(subpaths))) = self.objects.get(path_id & 0x3F)
                    {
                        let font = Font::default();
                        let state = GraphicsState {
                            pen,
                            brush: None,
                            font: &font,
                            text_color: Color::BLACK,
                        };
                        for sp in subpaths {
                            let pts: Vec<Point> =
                                sp.points.iter().map(|&(x, y)| self.map(x, y)).collect();
                            if pts.len() >= 2 {
                                if sp.closed {
                                    sink.polygon(&pts, &state);
                                } else {
                                    sink.polyline(&pts, &state);
                                }
                            }
                        }
                    }
                }
                true
            }
            EMFPLUS_DRAWIMAGE => {
                let img_id = (flags & 0xFF) as usize;
                let compressed = flags & FLAG_COMPRESSED != 0;
                // 0..4 ImageAttributesId, 4..8 SrcUnit, 8..24 SrcRectF, 24.. DestRect(F).
                if let Some(dest) = read_rect(data, 24, compressed) {
                    if let Some(Some(PlusObject::Image(Some(bm)))) = self.objects.get(img_id & 0x3F)
                    {
                        sink.image(self.map_rect(dest), bm);
                    }
                }
                true
            }
            EMFPLUS_DRAWSTRING => {
                let font_id = (flags & 0xFF) as usize;
                if let (Some(brush_val), Some(len), Some(layout)) =
                    (u32_at(data, 0), u32_at(data, 8), read_rect(data, 12, false))
                {
                    if let Some(s) = read_utf16(data, 28, len as usize) {
                        if !s.is_empty() {
                            let font = self.resolve_font(font_id);
                            let color = self
                                .resolve_brush(flags, brush_val)
                                .map_or(Color::BLACK, |b| b.color);
                            let state = GraphicsState {
                                pen: None,
                                brush: None,
                                font: &font,
                                text_color: color,
                            };
                            sink.text(&s, self.map(layout.left, layout.top), &state);
                        }
                    }
                }
                true
            }
            EMFPLUS_DRAWDRIVERSTRING => {
                let font_id = (flags & 0xFF) as usize;
                if let (Some(brush_val), Some(opts), Some(count)) =
                    (u32_at(data, 0), u32_at(data, 4), u32_at(data, 12))
                {
                    let n = count as usize;
                    // Bit 0 (CmapLookup) means the 16-bit entries are Unicode UTF-16 code units.
                    if opts & 0x0001 != 0 && n > 0 {
                        if let Some(s) = read_utf16(data, 16, n) {
                            let pos_off = 16usize.saturating_add(n.saturating_mul(2));
                            // Positions are aligned to 4 bytes after the u16 glyph array.
                            let aligned = (pos_off + 3) & !3;
                            if let (Some(px), Some(py)) =
                                (f32_at(data, aligned), f32_at(data, aligned + 4))
                            {
                                let font = self.resolve_font(font_id);
                                let color = self
                                    .resolve_brush(flags, brush_val)
                                    .map_or(Color::BLACK, |b| b.color);
                                let state = GraphicsState {
                                    pen: None,
                                    brush: None,
                                    font: &font,
                                    text_color: color,
                                };
                                sink.text(&s, self.map(px as f64, py as f64), &state);
                            }
                        }
                    }
                }
                true
            }
            EMFPLUS_SAVE | EMFPLUS_BEGINCONTAINER_NOPARAMS => {
                if let Some(stack_id) = u32_at(data, 0) {
                    self.saved.push(SavedState {
                        stack_id,
                        world: self.world,
                        page_scale: self.page_scale,
                    });
                }
                true
            }
            EMFPLUS_RESTORE | EMFPLUS_ENDCONTAINER => {
                if let Some(stack_id) = u32_at(data, 0) {
                    if let Some(pos) = self.saved.iter().rposition(|s| s.stack_id == stack_id) {
                        let restored = self.saved[pos].clone();
                        self.saved.truncate(pos);
                        self.world = restored.world;
                        self.page_scale = restored.page_scale;
                    }
                }
                true
            }
            EMFPLUS_SETWORLDTRANSFORM => {
                if let Some(m) = read_matrix(data, 0) {
                    self.world = m;
                }
                true
            }
            EMFPLUS_RESETWORLDTRANSFORM => {
                self.world = Matrix::IDENTITY;
                true
            }
            EMFPLUS_MULTIPLYWORLDTRANSFORM => {
                if let Some(m) = read_matrix(data, 0) {
                    self.apply_world(m, flags);
                }
                true
            }
            EMFPLUS_TRANSLATEWORLDTRANSFORM => {
                if let (Some(dx), Some(dy)) = (f32_at(data, 0), f32_at(data, 4)) {
                    let m = Matrix::scale_translate(1.0, 1.0, dx as f64, dy as f64);
                    self.apply_world(m, flags);
                }
                true
            }
            EMFPLUS_SCALEWORLDTRANSFORM => {
                if let (Some(sx), Some(sy)) = (f32_at(data, 0), f32_at(data, 4)) {
                    let m = Matrix::scale_translate(sx as f64, sy as f64, 0.0, 0.0);
                    self.apply_world(m, flags);
                }
                true
            }
            EMFPLUS_ROTATEWORLDTRANSFORM => {
                if let Some(deg) = f32_at(data, 0) {
                    let rad = (deg as f64).to_radians();
                    let (s, c) = rad.sin_cos();
                    let m = Matrix {
                        m11: c,
                        m12: s,
                        m21: -s,
                        m22: c,
                        dx: 0.0,
                        dy: 0.0,
                    };
                    self.apply_world(m, flags);
                }
                true
            }
            EMFPLUS_SETPAGETRANSFORM => {
                if let Some(scale) = f32_at(data, 0) {
                    if scale > 0.0 && scale.is_finite() {
                        self.page_scale = scale as f64;
                    }
                }
                true
            }
            // Rendering hints, comments, and clip records do not produce geometry and are safely ignored.
            EMFPLUS_COMMENT
            | EMFPLUS_SETRENDERINGORIGIN
            | EMFPLUS_SETANTIALIASMODE
            | EMFPLUS_SETTEXTRENDERINGHINT
            | EMFPLUS_SETTEXTCONTRAST
            | EMFPLUS_SETINTERPOLATIONMODE
            | EMFPLUS_SETPIXELOFFSETMODE
            | EMFPLUS_SETCOMPOSITINGMODE
            | EMFPLUS_SETCOMPOSITINGQUALITY
            | EMFPLUS_RESETCLIP
            | EMFPLUS_SETCLIPRECT
            | EMFPLUS_SETCLIPPATH
            | EMFPLUS_SETCLIPREGION
            | EMFPLUS_OFFSETCLIP => true,
            _ => false,
        }
    }

    /// Handle an `EmfPlusObject` record, assembling continued chunks when `FLAG_CONTINUATION` is set.
    fn handle_object(&mut self, flags: u16, data: &[u8]) {
        let id = (flags & 0xFF) as usize;
        let obj_type = (flags >> 8) & 0x7F;
        if flags & FLAG_CONTINUATION != 0 {
            let Some(total_size) = u32_at(data, 0).map(|v| v as usize) else {
                return;
            };
            let chunk = &data[4..];
            let cont = match self.continued.as_mut() {
                Some(c) if c.id == id && c.obj_type == obj_type => c,
                _ => {
                    self.continued = Some(ContinuedObject {
                        id,
                        obj_type,
                        total_size,
                        data: Vec::new(),
                    });
                    self.continued.as_mut().unwrap()
                }
            };
            cont.data.extend_from_slice(chunk);
            if cont.data.len() >= cont.total_size {
                if let Some(done) = self.continued.take() {
                    if let Some(obj) = parse_object(done.obj_type, &done.data) {
                        self.store_object(done.id, obj);
                    }
                }
            }
            return;
        }
        // Final chunk of a continued object (without FLAG_CONTINUATION) or standalone object.
        if let Some(mut cont) = self.continued.take() {
            if cont.id == id && cont.obj_type == obj_type {
                cont.data.extend_from_slice(data);
                if let Some(obj) = parse_object(cont.obj_type, &cont.data) {
                    self.store_object(cont.id, obj);
                }
                return;
            }
        }
        if let Some(obj) = parse_object(obj_type, data) {
            self.store_object(id, obj);
        }
    }

    fn store_object(&mut self, id: usize, obj: PlusObject) {
        if let Some(slot) = self.objects.get_mut(id & 0x3F) {
            *slot = Some(obj);
        }
    }

    fn read_points(
        &self,
        data: &[u8],
        off: usize,
        count: usize,
        compressed: bool,
    ) -> Option<Vec<Point>> {
        let stride = if compressed { 4 } else { 8 };
        let end = off.checked_add(count.checked_mul(stride)?)?;
        if end > data.len() {
            return None;
        }
        let mut pts = Vec::with_capacity(count);
        for i in 0..count {
            let o = off + i * stride;
            let (x, y) = if compressed {
                (i16_at(data, o)? as f64, i16_at(data, o + 2)? as f64)
            } else {
                (f32_at(data, o)? as f64, f32_at(data, o + 4)? as f64)
            };
            pts.push(self.map(x, y));
        }
        Some(pts)
    }
}

/// Parse an EMF+ object payload into a [`PlusObject`].
fn parse_object(obj_type: u16, data: &[u8]) -> Option<PlusObject> {
    match obj_type {
        OBJ_BRUSH => Some(PlusObject::Brush(parse_brush(data)?)),
        OBJ_PEN => Some(PlusObject::Pen(parse_pen(data)?)),
        OBJ_PATH => Some(PlusObject::Path(parse_path(data)?)),
        OBJ_FONT => Some(PlusObject::Font(parse_font(data)?)),
        OBJ_IMAGE => Some(PlusObject::Image(parse_image(data))),
        OBJ_REGION | OBJ_STRINGFORMAT | OBJ_IMAGEATTRIBUTES => Some(PlusObject::Other),
        _ => None,
    }
}

/// Parse an `EmfPlusBrush` ([MS-EMFPLUS] §2.2.1.1).
fn parse_brush(data: &[u8]) -> Option<Option<Brush>> {
    let btype = u32_at(data, 4)?;
    match btype {
        0 => Some(brush_from_argb(u32_at(data, 8)?)), // SolidColor
        1 => Some(brush_from_argb(u32_at(data, 12)?)), // HatchFill -> ForeColor
        3 => Some(brush_from_argb(u32_at(data, 16)?)), // PathGradient -> CenterColor
        4 => Some(brush_from_argb(u32_at(data, 32)?)), // LinearGradient -> StartColor
        _ => Some(None),
    }
}

/// Parse an `EmfPlusPen` ([MS-EMFPLUS] §2.2.1.7 & §2.2.2.33).
fn parse_pen(data: &[u8]) -> Option<Option<Pen>> {
    // 0..4 Version, 4..8 Type, 8..12 PenDataFlags, 12..16 PenUnit, 16..20 PenWidth.
    let flags = u32_at(data, 8)?;
    let width = f32_at(data, 16)? as f64;
    let mut off = 20usize;
    let mut style = PenStyle::Solid;

    if flags & 0x0001 != 0 {
        off = off.checked_add(24)?; // Transform (6×f32)
    }
    if flags & 0x0002 != 0 {
        off = off.checked_add(4)?; // StartCap
    }
    if flags & 0x0004 != 0 {
        off = off.checked_add(4)?; // EndCap
    }
    if flags & 0x0008 != 0 {
        off = off.checked_add(4)?; // Join
    }
    if flags & 0x0010 != 0 {
        off = off.checked_add(4)?; // MiterLimit
    }
    if flags & 0x0020 != 0 {
        let ls = u32_at(data, off)?;
        style = match ls {
            1 => PenStyle::Dash,
            2 => PenStyle::Dot,
            3 => PenStyle::DashDot,
            4 => PenStyle::DashDotDot,
            _ => PenStyle::Solid,
        };
        off = off.checked_add(4)?;
    }
    if flags & 0x0040 != 0 {
        off = off.checked_add(4)?; // DashedLineCap
    }
    if flags & 0x0080 != 0 {
        off = off.checked_add(4)?; // DashedLineOffset
    }
    if flags & 0x0100 != 0 {
        let count = u32_at(data, off)? as usize;
        off = off.checked_add(4)?.checked_add(count.checked_mul(4)?)?;
    }
    if flags & 0x0200 != 0 {
        off = off.checked_add(4)?; // Alignment
    }
    if flags & 0x0400 != 0 {
        let count = u32_at(data, off)? as usize;
        off = off.checked_add(4)?.checked_add(count.checked_mul(4)?)?;
    }
    if flags & 0x0800 != 0 {
        let sz = u32_at(data, off)? as usize;
        off = off.checked_add(4)?.checked_add(sz)?;
    }
    if flags & 0x1000 != 0 {
        let sz = u32_at(data, off)? as usize;
        off = off.checked_add(4)?.checked_add(sz)?;
    }

    let brush_slice = data.get(off..)?;
    let Some(brush) = parse_brush(brush_slice)? else {
        return Some(None);
    };
    Some(Some(Pen {
        color: brush.color,
        width: width.max(0.0),
        style,
    }))
}

/// Parse an `EmfPlusPath` ([MS-EMFPLUS] §2.2.1.6), flattening cubic Bézier segments into subpaths.
fn parse_path(data: &[u8]) -> Option<Vec<Subpath>> {
    let count = u32_at(data, 4)? as usize;
    let flags = u16_at(data, 8)?;
    // Skip RLE-encoded point types (0x1000) or relative points (0x0800) cleanly.
    if (flags & 0x1800) != 0 {
        return None;
    }
    let compressed = (flags & 0x4000) != 0;
    let stride = if compressed { 4 } else { 8 };
    let pts_end = 12usize.checked_add(count.checked_mul(stride)?)?;
    let types_end = pts_end.checked_add(count)?;
    if types_end > data.len() {
        return None;
    }
    let mut raw_pts = Vec::with_capacity(count);
    for i in 0..count {
        let o = 12 + i * stride;
        let (x, y) = if compressed {
            (i16_at(data, o)? as f64, i16_at(data, o + 2)? as f64)
        } else {
            (f32_at(data, o)? as f64, f32_at(data, o + 4)? as f64)
        };
        raw_pts.push((x, y));
    }
    let types = &data[pts_end..types_end];

    let mut subpaths: Vec<Subpath> = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    let mut i = 0usize;
    while i < count {
        let t = types[i];
        let kind = t & 0x0F;
        let close = (t & 0x80) != 0;
        match kind {
            0 => {
                // Start of new subpath.
                if !cur.is_empty() {
                    subpaths.push(Subpath {
                        points: std::mem::take(&mut cur),
                        closed: false,
                    });
                }
                cur.push(raw_pts[i]);
                i += 1;
            }
            1 => {
                // Line to point.
                cur.push(raw_pts[i]);
                i += 1;
            }
            3 => {
                // Cubic Bézier: 3 points (c1, c2, p3) from the previous anchor.
                if i + 2 < count {
                    let p0 = cur.last().copied().unwrap_or(raw_pts[i]);
                    let (c1, c2, p3) = (raw_pts[i], raw_pts[i + 1], raw_pts[i + 2]);
                    let close_end = (types[i + 2] & 0x80) != 0;
                    for step in 1..=BEZIER_STEPS {
                        let s = step as f64 / BEZIER_STEPS as f64;
                        let ms = 1.0 - s;
                        let x = ms * ms * ms * p0.0
                            + 3.0 * ms * ms * s * c1.0
                            + 3.0 * ms * s * s * c2.0
                            + s * s * s * p3.0;
                        let y = ms * ms * ms * p0.1
                            + 3.0 * ms * ms * s * c1.1
                            + 3.0 * ms * s * s * c2.1
                            + s * s * s * p3.1;
                        cur.push((x, y));
                    }
                    i += 3;
                    if close_end {
                        subpaths.push(Subpath {
                            points: std::mem::take(&mut cur),
                            closed: true,
                        });
                    }
                    continue;
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
        if close && !cur.is_empty() {
            subpaths.push(Subpath {
                points: std::mem::take(&mut cur),
                closed: true,
            });
        }
    }
    if !cur.is_empty() {
        subpaths.push(Subpath {
            points: cur,
            closed: false,
        });
    }
    Some(subpaths)
}

/// Parse an `EmfPlusFont` ([MS-EMFPLUS] §2.2.1.3).
fn parse_font(data: &[u8]) -> Option<Font> {
    let em_size = f32_at(data, 4)? as f64;
    let style = i32_at(data, 12)?;
    let len = u32_at(data, 20)? as usize;
    let face = read_utf16(data, 24, len)?;
    Some(Font {
        face,
        height: -em_size.abs(),
        weight: if style & 1 != 0 { 700 } else { 400 },
        italic: (style & 2) != 0,
        underline: (style & 4) != 0,
        escapement: 0,
    })
}

/// Parse an `EmfPlusImage` ([MS-EMFPLUS] §2.2.1.4), extracting compressed PNG/JPEG/BMP payloads.
fn parse_image(data: &[u8]) -> Option<Bitmap> {
    let img_type = u32_at(data, 4)?;
    if img_type != 1 {
        // Only ImageDataTypeBitmap (1) is unpacked; nested metafiles return None.
        return None;
    }
    let bitmap_type = u32_at(data, 24)?;
    if bitmap_type != 1 {
        // BitmapDataTypeCompressed (1) carries a complete PNG/JPEG/BMP file starting at offset 28.
        return None;
    }
    let raw = data.get(28..)?;
    let format = if raw.starts_with(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) {
        BitmapFormat::Png
    } else if raw.starts_with(&[0xFF, 0xD8, 0xFF]) {
        BitmapFormat::Jpeg
    } else if raw.starts_with(b"BM") {
        BitmapFormat::Bmp
    } else {
        return None;
    };
    Some(Bitmap {
        format,
        bytes: raw.to_vec(),
    })
}

fn brush_from_argb(argb: u32) -> Option<Brush> {
    let color = Color::from_argb(argb);
    if color.a == 0 {
        None
    } else {
        Some(Brush { color })
    }
}

/// Read an EMF+ `Rect` (`i16` x, y, w, h) or `RectF` (`f32` x, y, w, h).
fn read_rect(data: &[u8], off: usize, compressed: bool) -> Option<Rect> {
    let (x, y, w, h) = if compressed {
        (
            i16_at(data, off)? as f64,
            i16_at(data, off + 2)? as f64,
            i16_at(data, off + 4)? as f64,
            i16_at(data, off + 6)? as f64,
        )
    } else {
        (
            f32_at(data, off)? as f64,
            f32_at(data, off + 4)? as f64,
            f32_at(data, off + 8)? as f64,
            f32_at(data, off + 12)? as f64,
        )
    };
    Some(Rect::from_corners(
        Point::new(x, y),
        Point::new(x + w, y + h),
    ))
}

fn read_matrix(data: &[u8], off: usize) -> Option<Matrix> {
    Some(Matrix {
        m11: f32_at(data, off)? as f64,
        m12: f32_at(data, off + 4)? as f64,
        m21: f32_at(data, off + 8)? as f64,
        m22: f32_at(data, off + 12)? as f64,
        dx: f32_at(data, off + 16)? as f64,
        dy: f32_at(data, off + 20)? as f64,
    })
}

fn read_utf16(data: &[u8], off: usize, len: usize) -> Option<String> {
    let end = off.checked_add(len.checked_mul(2)?)?;
    let bytes = data.get(off..end)?;
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_le_bytes(*c))
        .collect();
    Some(String::from_utf16_lossy(&units))
}
