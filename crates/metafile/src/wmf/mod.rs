//! WMF (Windows Metafile) parsing ([MS-WMF]).
//!
//! [`parse_wmf`] replays both **Aldus placeable** (`0x9AC6CDD7` 22-byte prefix + `META_HEADER`)
//! and **bare** (`META_HEADER` only) WMF streams against a [`MetafileSink`], applying the WMF
//! device context (window/viewport mapping, lowest-free-slot object table, `SAVEDC`/`RESTOREDC`)
//! so the sink receives device-space geometry and a resolved graphics state. Unknown records are
//! skipped by their length; a truncated or malformed stream returns an [`Error`] without panicking.
//!
//! [MS-WMF]: https://learn.microsoft.com/openspecs/windows_protocols/ms-wmf/

use crate::dc::{graphics_state, map_rect, pen_from, Dc, GdiObject, BS_NULL};
use crate::dib::inline_dib_to_bitmap;
use crate::reader::{i16_at, u16_at, u32_at};
use crate::{
    Brush, Color, Error, Font, MetafileHeader, MetafileSink, Point, Primitive, Recording, Rect,
};

// Aldus placeable header magic (little-endian 0x9AC6CDD7 -> bytes D7 CD C6 9A).
const PLACEABLE_KEY: u32 = 0x9AC6_CDD7;
const PLACEABLE_HEADER_BYTES: usize = 22;
const META_HEADER_MIN_WORDS: u16 = 9;

// WMF map modes ([MS-WMF] §2.1.1.16).
const MM_TEXT: u16 = 1;

// WMF record function codes ([MS-WMF] §2.1.1.1).
const META_EOF: u16 = 0x0000;
const META_SAVEDC: u16 = 0x001E;
const META_CREATEPALETTE: u16 = 0x00F7;
const META_SETMAPMODE: u16 = 0x0103;
const META_RESTOREDC: u16 = 0x0127;
const META_SELECTOBJECT: u16 = 0x012D;
const META_DIBCREATEPATTERNBRUSH: u16 = 0x0142;
const META_DELETEOBJECT: u16 = 0x01F0;
const META_CREATEPATTERNBRUSH: u16 = 0x01F9;
const META_SETTEXTCOLOR: u16 = 0x0209;
const META_SETWINDOWORG: u16 = 0x020B;
const META_SETWINDOWEXT: u16 = 0x020C;
const META_SETVIEWPORTORG: u16 = 0x020D;
const META_SETVIEWPORTEXT: u16 = 0x020E;
const META_OFFSETWINDOWORG: u16 = 0x020F;
const META_OFFSETVIEWPORTORG: u16 = 0x0211;
const META_LINETO: u16 = 0x0213;
const META_MOVETO: u16 = 0x0214;
const META_CREATEPENINDIRECT: u16 = 0x02FA;
const META_CREATEFONTINDIRECT: u16 = 0x02FB;
const META_CREATEBRUSHINDIRECT: u16 = 0x02FC;
const META_CREATEBITMAPINDIRECT: u16 = 0x02FD;
const META_POLYGON: u16 = 0x0324;
const META_POLYLINE: u16 = 0x0325;
const META_SCALEWINDOWEXT: u16 = 0x0410;
const META_SCALEVIEWPORTEXT: u16 = 0x0412;
const META_ELLIPSE: u16 = 0x0418;
const META_RECTANGLE: u16 = 0x041B;
const META_TEXTOUT: u16 = 0x0521;
const META_POLYPOLYGON: u16 = 0x0538;
const META_ROUNDRECT: u16 = 0x061C;
const META_CREATEBITMAP: u16 = 0x06FE;
const META_CREATEREGION: u16 = 0x06FF;
const META_DIBBITBLT: u16 = 0x0940;
const META_EXTTEXTOUT: u16 = 0x0A32;
const META_DIBSTRETCHBLT: u16 = 0x0B41;
const META_SETDIBTODEV: u16 = 0x0D33;
const META_STRETCHDIB: u16 = 0x0F43;

// ExtTextOut option flags that introduce an 8-byte clip/opaque rectangle before the string.
const ETO_OPAQUE: u16 = 0x0002;
const ETO_CLIPPED: u16 = 0x0004;

/// Parsed WMF preamble: the optional placeable header facts plus the byte offset of the first
/// record following `META_HEADER`.
struct WmfPreamble {
    placeable_header: Option<MetafileHeader>,
    records_start: usize,
}

/// Parse a WMF byte stream (placeable or bare), driving `sink` with its decoded primitives.
/// Returns the parsed [`MetafileHeader`] on success.
///
/// # Errors
/// Returns [`Error::NotAMetafile`] if the stream carries neither a valid Aldus placeable header
/// nor a valid `META_HEADER`, [`Error::UnexpectedEof`] if a record runs past the end of the
/// buffer (or the stream ends without `META_EOF`), and [`Error::Malformed`] for a structurally
/// invalid record (smaller than its 6-byte header or size overflow).
pub fn parse_wmf<S: MetafileSink>(bytes: &[u8], sink: &mut S) -> Result<MetafileHeader, Error> {
    let preamble = parse_preamble(bytes)?;

    if let Some(header) = preamble.placeable_header {
        sink.header(&header);
        let mut dc = Dc::new();
        dc.set_default_viewport(
            (header.bounds.left, header.bounds.top),
            (header.bounds.width(), header.bounds.height()),
        );
        replay_records(bytes, preamble.records_start, &mut dc, sink)?;
        return Ok(header);
    }

    // Bare WMF carries no header bounding box: look for an initial SETWINDOWORG/SETWINDOWEXT
    // window rectangle; if the stream sets one we can stream directly in one pass, otherwise
    // collect into a temporary `Recording` to derive tight bounds before notifying `sink.header`.
    if let Some(bounds) = scan_initial_window(bytes, preamble.records_start) {
        let header = MetafileHeader {
            bounds,
            frame: None,
        };
        sink.header(&header);
        let mut dc = Dc::new();
        dc.set_default_viewport((bounds.left, bounds.top), (bounds.width(), bounds.height()));
        replay_records(bytes, preamble.records_start, &mut dc, sink)?;
        return Ok(header);
    }

    let mut rec = Recording::default();
    let mut dc = Dc::new();
    replay_records(bytes, preamble.records_start, &mut dc, &mut rec)?;
    let bounds = bounds_of_primitives(&rec.primitives).unwrap_or(Rect {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    });
    let header = MetafileHeader {
        bounds,
        frame: None,
    };
    sink.header(&header);
    replay_recording(&rec, sink);
    Ok(header)
}

/// Validate the optional 22-byte Aldus placeable header and the 18-byte `META_HEADER`.
fn parse_preamble(bytes: &[u8]) -> Result<WmfPreamble, Error> {
    let (meta_off, placeable_header) = if u32_at(bytes, 0) == Some(PLACEABLE_KEY) {
        if bytes.len() < PLACEABLE_HEADER_BYTES {
            return Err(Error::eof(bytes.len()));
        }
        let left = i16_at(bytes, 6).ok_or(Error::eof(6))? as f64;
        let top = i16_at(bytes, 8).ok_or(Error::eof(8))? as f64;
        let right = i16_at(bytes, 10).ok_or(Error::eof(10))? as f64;
        let bottom = i16_at(bytes, 12).ok_or(Error::eof(12))? as f64;
        let inch = u16_at(bytes, 14).ok_or(Error::eof(14))? as f64;
        let bounds = Rect {
            left: left.min(right),
            top: top.min(bottom),
            right: left.max(right),
            bottom: top.max(bottom),
        };
        let frame = if inch > 0.0 {
            let scale = 2540.0 / inch; // 0.01 mm per logical unit
            Some(Rect {
                left: bounds.left * scale,
                top: bounds.top * scale,
                right: bounds.right * scale,
                bottom: bounds.bottom * scale,
            })
        } else {
            None
        };
        (
            PLACEABLE_HEADER_BYTES,
            Some(MetafileHeader { bounds, frame }),
        )
    } else {
        (0, None)
    };

    // META_HEADER (18 bytes): Type (1=memory, 2=disk), HeaderSize (>=9 words), Version (0x0100|0x0300).
    let Some(mtype) = u16_at(bytes, meta_off) else {
        return Err(if placeable_header.is_some() {
            Error::eof(meta_off)
        } else {
            Error::NotAMetafile
        });
    };
    let Some(hdr_words) = u16_at(bytes, meta_off + 2) else {
        return Err(if placeable_header.is_some() {
            Error::eof(meta_off + 2)
        } else {
            Error::NotAMetafile
        });
    };
    let Some(version) = u16_at(bytes, meta_off + 4) else {
        return Err(if placeable_header.is_some() {
            Error::eof(meta_off + 4)
        } else {
            Error::NotAMetafile
        });
    };
    if !matches!(mtype, 1 | 2)
        || hdr_words < META_HEADER_MIN_WORDS
        || !matches!(version, 0x0100 | 0x0300)
    {
        return Err(if placeable_header.is_some() {
            Error::malformed("invalid META_HEADER after placeable header", meta_off)
        } else {
            Error::NotAMetafile
        });
    }
    let hdr_bytes = (hdr_words as usize)
        .checked_mul(2)
        .ok_or(Error::malformed("header size overflow", meta_off + 2))?;
    let records_start = meta_off
        .checked_add(hdr_bytes)
        .ok_or(Error::malformed("header end overflow", meta_off))?;
    if records_start > bytes.len() {
        return Err(Error::eof(records_start));
    }

    Ok(WmfPreamble {
        placeable_header,
        records_start,
    })
}

/// Walk the WMF record stream starting at `start`, dispatching each record until `META_EOF`.
fn replay_records<S: MetafileSink>(
    bytes: &[u8],
    start: usize,
    dc: &mut Dc,
    sink: &mut S,
) -> Result<(), Error> {
    let mut pos = start;
    loop {
        let words = u32_at(bytes, pos).ok_or(Error::eof(pos))? as usize;
        let func = u16_at(bytes, pos + 4).ok_or(Error::eof(pos + 4))?;
        if words < 3 {
            return Err(
                Error::malformed("record smaller than its header", pos).in_record(u32::from(func))
            );
        }
        let size = words
            .checked_mul(2)
            .ok_or(Error::malformed("record size overflow", pos).in_record(u32::from(func)))?;
        let end = pos
            .checked_add(size)
            .ok_or(Error::malformed("record end overflow", pos).in_record(u32::from(func)))?;
        let rec = bytes.get(pos..end).ok_or(Error::eof(pos))?;

        if func == META_EOF {
            break;
        }
        decode_record(func, rec, dc, sink);
        pos = end;
    }
    Ok(())
}

/// Look ahead in a bare WMF for its initial `META_SETWINDOWORG` / `META_SETWINDOWEXT` setup so we
/// can announce a clean `MetafileHeader::bounds` before streaming records.
fn scan_initial_window(bytes: &[u8], start: usize) -> Option<Rect> {
    let mut pos = start;
    let mut win_org: (f64, f64) = (0.0, 0.0);
    let mut win_ext: Option<(f64, f64)> = None;
    while pos + 6 <= bytes.len() {
        let words = u32_at(bytes, pos)? as usize;
        if words < 3 {
            return None;
        }
        let func = u16_at(bytes, pos + 4)?;
        let size = words.checked_mul(2)?;
        let end = pos.checked_add(size)?;
        let rec = bytes.get(pos..end)?;
        match func {
            META_EOF => break,
            META_SETWINDOWORG => {
                let y = i16_at(rec, 6)? as f64;
                let x = i16_at(rec, 8)? as f64;
                win_org = (x, y);
            }
            META_SETWINDOWEXT => {
                let y = i16_at(rec, 6)? as f64;
                let x = i16_at(rec, 8)? as f64;
                if x != 0.0 && y != 0.0 {
                    win_ext = Some((x, y));
                }
            }
            // Stop scanning once drawing begins.
            META_RECTANGLE | META_ROUNDRECT | META_ELLIPSE | META_POLYGON | META_POLYLINE
            | META_POLYPOLYGON | META_LINETO | META_TEXTOUT | META_EXTTEXTOUT | META_STRETCHDIB
            | META_DIBSTRETCHBLT | META_DIBBITBLT | META_SETDIBTODEV => break,
            _ => {}
        }
        pos = end;
    }
    let (wx, wy) = win_ext?;
    Some(Rect::from_corners(
        Point::new(win_org.0, win_org.1),
        Point::new(win_org.0 + wx, win_org.1 + wy),
    ))
}

/// Decode one WMF record into `dc`, emitting primitives to `sink`. Short/garbage parameter payloads
/// return `None` and are skipped safely while the outer loop advances by `RecordSize`.
fn decode_record<S: MetafileSink>(func: u16, rec: &[u8], dc: &mut Dc, sink: &mut S) -> Option<()> {
    match func {
        META_SAVEDC => dc.save(),
        META_RESTOREDC => dc.restore(i16_at(rec, 6)? as i32),
        META_SETMAPMODE => {
            if u16_at(rec, 6)? == MM_TEXT {
                dc.reset_mm_text();
            }
        }
        // Note: WMF 16-bit parameter order is reversed (Y before X, Bottom/Right before Top/Left).
        META_SETWINDOWORG => dc.set_window_org(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64),
        META_SETWINDOWEXT => dc.set_window_ext(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64),
        META_SETVIEWPORTORG => dc.set_viewport_org(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64),
        META_SETVIEWPORTEXT => dc.set_viewport_ext(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64),
        META_OFFSETWINDOWORG => {
            dc.offset_window_org(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64)
        }
        META_OFFSETVIEWPORTORG => {
            dc.offset_viewport_org(i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64)
        }
        META_SCALEWINDOWEXT => {
            let y_den = i16_at(rec, 6)? as f64;
            let y_num = i16_at(rec, 8)? as f64;
            let x_den = i16_at(rec, 10)? as f64;
            let x_num = i16_at(rec, 12)? as f64;
            dc.scale_window_ext(x_num, x_den, y_num, y_den);
        }
        META_SCALEVIEWPORTEXT => {
            let y_den = i16_at(rec, 6)? as f64;
            let y_num = i16_at(rec, 8)? as f64;
            let x_den = i16_at(rec, 10)? as f64;
            let x_num = i16_at(rec, 12)? as f64;
            dc.scale_viewport_ext(x_num, x_den, y_num, y_den);
        }
        META_SETTEXTCOLOR => dc.cur.text_color = Color::from_colorref(u32_at(rec, 6)?),
        META_MOVETO => {
            dc.cur.point = (i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64);
        }
        META_LINETO => {
            let to = (i16_at(rec, 8)? as f64, i16_at(rec, 6)? as f64);
            let state = graphics_state(dc);
            let pts = [dc.map(dc.cur.point.0, dc.cur.point.1), dc.map(to.0, to.1)];
            sink.polyline(&pts, &state);
            dc.cur.point = to;
        }
        META_RECTANGLE => {
            let bounds = map_rect(dc, read_rect_brtl(rec, 6)?);
            sink.rectangle(bounds, &graphics_state(dc));
        }
        META_ROUNDRECT => {
            // 6..10 hold corner ellipse height/width; 10..18 hold Bottom, Right, Top, Left.
            let bounds = map_rect(dc, read_rect_brtl(rec, 10)?);
            sink.rectangle(bounds, &graphics_state(dc));
        }
        META_ELLIPSE => {
            let bounds = map_rect(dc, read_rect_brtl(rec, 6)?);
            sink.ellipse(bounds, &graphics_state(dc));
        }
        META_POLYGON => {
            let count = u16_at(rec, 6)? as usize;
            let pts = read_points_s(rec, 8, count, dc)?;
            if !pts.is_empty() {
                sink.polygon(&pts, &graphics_state(dc));
            }
        }
        META_POLYLINE => {
            let count = u16_at(rec, 6)? as usize;
            let pts = read_points_s(rec, 8, count, dc)?;
            if !pts.is_empty() {
                sink.polyline(&pts, &graphics_state(dc));
            }
        }
        META_POLYPOLYGON => {
            let n_polys = u16_at(rec, 6)? as usize;
            let counts_at = 8usize;
            let mut offset = counts_at.checked_add(n_polys.checked_mul(2)?)?;
            let state = graphics_state(dc);
            for i in 0..n_polys {
                let c = u16_at(rec, counts_at + i * 2)? as usize;
                let pts = read_points_s(rec, offset, c, dc)?;
                offset = offset.checked_add(c.checked_mul(4)?)?;
                if !pts.is_empty() {
                    sink.polygon(&pts, &state);
                }
            }
        }
        META_TEXTOUT => {
            let len = i16_at(rec, 6)?;
            if len <= 0 {
                return Some(());
            }
            let n = len as usize;
            let bytes = rec.get(8..8usize.checked_add(n)?)?;
            let padded = (n + 1) & !1;
            let pos_off = 8usize.checked_add(padded)?;
            let y = i16_at(rec, pos_off)? as f64;
            let x = i16_at(rec, pos_off + 2)? as f64;
            let s: String = bytes.iter().map(|&b| b as char).collect();
            if !s.is_empty() {
                sink.text(&s, dc.map(x, y), &graphics_state(dc));
            }
        }
        META_EXTTEXTOUT => {
            let y = i16_at(rec, 6)? as f64;
            let x = i16_at(rec, 8)? as f64;
            let len = i16_at(rec, 10)?;
            if len <= 0 {
                return Some(());
            }
            let opts = u16_at(rec, 12)?;
            let str_off: usize = if (opts & (ETO_OPAQUE | ETO_CLIPPED)) != 0 {
                22
            } else {
                14
            };
            let n = len as usize;
            let bytes = rec.get(str_off..str_off.checked_add(n)?)?;
            let s: String = bytes.iter().map(|&b| b as char).collect();
            if !s.is_empty() {
                sink.text(&s, dc.map(x, y), &graphics_state(dc));
            }
        }
        META_STRETCHDIB => {
            // 6..10 ROP, 10..12 ColorUsage, 12..20 Src (H,W,Y,X), 20..28 Dest (H,W,Y,X), 28.. DIB.
            let dh = i16_at(rec, 20)? as f64;
            let dw = i16_at(rec, 22)? as f64;
            let dy = i16_at(rec, 24)? as f64;
            let dx = i16_at(rec, 26)? as f64;
            emit_inline_dib(rec.get(28..)?, dx, dy, dw, dh, dc, sink)?;
        }
        META_DIBSTRETCHBLT => {
            // 6..10 ROP, 10..18 Src (H,W,Y,X), 18..26 Dest (H,W,Y,X), 26.. optional DIB.
            if rec.len() <= 26 {
                return Some(());
            }
            let dh = i16_at(rec, 18)? as f64;
            let dw = i16_at(rec, 20)? as f64;
            let dy = i16_at(rec, 22)? as f64;
            let dx = i16_at(rec, 24)? as f64;
            emit_inline_dib(rec.get(26..)?, dx, dy, dw, dh, dc, sink)?;
        }
        META_DIBBITBLT => {
            // 6..10 ROP, 10..14 Src (Y,X), 14..22 Dest (H,W,Y,X), 22.. optional DIB.
            if rec.len() <= 22 {
                return Some(());
            }
            let dh = i16_at(rec, 14)? as f64;
            let dw = i16_at(rec, 16)? as f64;
            let dy = i16_at(rec, 18)? as f64;
            let dx = i16_at(rec, 20)? as f64;
            emit_inline_dib(rec.get(22..)?, dx, dy, dw, dh, dc, sink)?;
        }
        META_SETDIBTODEV => {
            // 6..8 ColorUsage, 8..12 Scans, 12..16 Src (Y,X), 16..24 Dest (H,W,Y,X), 24.. DIB.
            let dh = i16_at(rec, 16)? as f64;
            let dw = i16_at(rec, 18)? as f64;
            let dy = i16_at(rec, 20)? as f64;
            let dx = i16_at(rec, 22)? as f64;
            emit_inline_dib(rec.get(24..)?, dx, dy, dw, dh, dc, sink)?;
        }
        META_CREATEPENINDIRECT => {
            // PenStyle u16 (6), Width PointS (x: i16 at 8, y: i16 at 10), ColorRef u32 (12).
            let style = u32::from(u16_at(rec, 6)?);
            let width = i16_at(rec, 8)? as f64;
            let color = u32_at(rec, 12)?;
            dc.insert_object(GdiObject::Pen(pen_from(style, width, color)));
        }
        META_CREATEBRUSHINDIRECT => {
            // BrushStyle u16 (6), ColorRef u32 (8), BrushHatch u16 (12).
            let style = u32::from(u16_at(rec, 6)?);
            let brush = if style == BS_NULL {
                None
            } else {
                Some(Brush {
                    color: Color::from_colorref(u32_at(rec, 8)?),
                })
            };
            dc.insert_object(GdiObject::Brush(brush));
        }
        META_CREATEFONTINDIRECT => {
            dc.insert_object(GdiObject::Font(read_wmf_font(rec, 6)?));
        }
        // Non-drawable handle-allocating records: reserve their exact slot so subsequent object
        // indices match the writer's object table ([MS-WMF] §1.3.1).
        META_CREATEPALETTE
        | META_CREATEREGION
        | META_CREATEPATTERNBRUSH
        | META_DIBCREATEPATTERNBRUSH
        | META_CREATEBITMAPINDIRECT
        | META_CREATEBITMAP => {
            dc.insert_object(GdiObject::Other);
        }
        META_SELECTOBJECT => {
            let idx = u32::from(u16_at(rec, 6)?);
            match dc.object(idx) {
                Some(GdiObject::Pen(p)) => dc.cur.pen = *p,
                Some(GdiObject::Brush(b)) => dc.cur.brush = *b,
                Some(GdiObject::Font(f)) => dc.cur.font = f.clone(),
                Some(GdiObject::Other) | None => {}
            }
        }
        META_DELETEOBJECT => {
            dc.clear_object(u32::from(u16_at(rec, 6)?));
        }
        _ => {} // unknown/unhandled: skip cleanly by RecordSize
    }
    Some(())
}

/// Read a WMF rectangle stored in reversed `(bottom, right, top, left)` `i16` order at `off`.
fn read_rect_brtl(rec: &[u8], off: usize) -> Option<Rect> {
    let b = i16_at(rec, off)? as f64;
    let r = i16_at(rec, off + 2)? as f64;
    let t = i16_at(rec, off + 4)? as f64;
    let l = i16_at(rec, off + 6)? as f64;
    Some(Rect {
        left: l.min(r),
        top: t.min(b),
        right: l.max(r),
        bottom: t.max(b),
    })
}

/// Read `count` WMF `PointS` (`x: i16`, `y: i16`) points at `off`, transformed through `dc`.
fn read_points_s(rec: &[u8], off: usize, count: usize, dc: &Dc) -> Option<Vec<Point>> {
    let need = off.checked_add(count.checked_mul(4)?)?;
    if need > rec.len() {
        return None;
    }
    let mut pts = Vec::with_capacity(count);
    for i in 0..count {
        let o = off + i * 4;
        let x = i16_at(rec, o)? as f64;
        let y = i16_at(rec, o + 2)? as f64;
        pts.push(dc.map(x, y));
    }
    Some(pts)
}

/// Read a WMF 16-bit `Font` object ([MS-WMF] §2.2.1.2) at `off`:
/// `Height` i16 (0), `Width` i16 (2), `Escapement` i16 (4), `Orientation` i16 (6),
/// `Weight` i16 (8), `Italic` u8 (10), `Underline` u8 (11), ..., `Facename` ANSI at 18..50.
fn read_wmf_font(rec: &[u8], off: usize) -> Option<Font> {
    let height = i16_at(rec, off)? as f64;
    let escapement = i32::from(i16_at(rec, off + 4)?);
    let weight = i32::from(i16_at(rec, off + 8)?).clamp(0, 1000) as u16;
    let italic = rec.get(off + 10).copied().unwrap_or(0) != 0;
    let underline = rec.get(off + 11).copied().unwrap_or(0) != 0;
    let face_off = off + 18;
    let face_slice = rec
        .get(face_off..rec.len().min(face_off + 32))
        .unwrap_or(&[]);
    let end = face_slice
        .iter()
        .position(|&b| b == 0)
        .unwrap_or(face_slice.len());
    let face: String = face_slice[..end].iter().map(|&b| b as char).collect();
    Some(Font {
        face,
        height,
        weight,
        italic,
        underline,
        escapement,
    })
}

/// Repackage an inline WMF DIB and emit it into the mapped destination box.
fn emit_inline_dib<S: MetafileSink>(
    dib: &[u8],
    dx: f64,
    dy: f64,
    dw: f64,
    dh: f64,
    dc: &Dc,
    sink: &mut S,
) -> Option<()> {
    let bitmap = inline_dib_to_bitmap(dib)?;
    let bounds = Rect::from_corners(dc.map(dx, dy), dc.map(dx + dw, dy + dh));
    sink.image(bounds, &bitmap);
    Some(())
}

/// Compute a tight bounding box over recorded primitives (fallback for bare WMFs without
/// `META_PLACEABLE` or `META_SETWINDOWEXT`).
fn bounds_of_primitives(prims: &[Primitive]) -> Option<Rect> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    let mut include_pt = |p: Point| {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    };
    for p in prims {
        match p {
            Primitive::Polyline { points, .. } | Primitive::Polygon { points, .. } => {
                for &pt in points {
                    include_pt(pt);
                }
            }
            Primitive::Rectangle { bounds, .. }
            | Primitive::Ellipse { bounds, .. }
            | Primitive::Image { bounds, .. } => {
                include_pt(Point::new(bounds.left, bounds.top));
                include_pt(Point::new(bounds.right, bounds.bottom));
            }
            Primitive::Text { position, .. } => include_pt(*position),
        }
    }
    if min_x.is_finite() && min_y.is_finite() && max_x.is_finite() && max_y.is_finite() {
        Some(Rect {
            left: min_x,
            top: min_y,
            right: max_x,
            bottom: max_y,
        })
    } else {
        None
    }
}

/// Replay a buffered [`Recording`]'s primitives into `sink`.
fn replay_recording<S: MetafileSink>(rec: &Recording, sink: &mut S) {
    let default_font = Font::default();
    for p in &rec.primitives {
        match p {
            Primitive::Polyline { points, pen } => {
                let state = crate::GraphicsState {
                    pen: *pen,
                    brush: None,
                    font: &default_font,
                    text_color: Color::BLACK,
                };
                sink.polyline(points, &state);
            }
            Primitive::Polygon { points, pen, brush } => {
                let state = crate::GraphicsState {
                    pen: *pen,
                    brush: *brush,
                    font: &default_font,
                    text_color: Color::BLACK,
                };
                sink.polygon(points, &state);
            }
            Primitive::Rectangle { bounds, pen, brush } => {
                let state = crate::GraphicsState {
                    pen: *pen,
                    brush: *brush,
                    font: &default_font,
                    text_color: Color::BLACK,
                };
                sink.rectangle(*bounds, &state);
            }
            Primitive::Ellipse { bounds, pen, brush } => {
                let state = crate::GraphicsState {
                    pen: *pen,
                    brush: *brush,
                    font: &default_font,
                    text_color: Color::BLACK,
                };
                sink.ellipse(*bounds, &state);
            }
            Primitive::Text {
                text,
                position,
                font,
                color,
            } => {
                let state = crate::GraphicsState {
                    pen: None,
                    brush: None,
                    font,
                    text_color: *color,
                };
                sink.text(text, *position, &state);
            }
            Primitive::Image { bounds, bitmap } => sink.image(*bounds, bitmap),
        }
    }
}
