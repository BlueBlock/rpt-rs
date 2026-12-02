//! Integration tests for embedded EMF+ (GDI+) record playback inside `EMR_COMMENT` blocks.

use metafile::{
    collect_emf, BitmapFormat, Brush, Color, Feature, PenStyle, Point, Primitive, Rect,
};

const EMR_HEADER: u32 = 1;
const EMR_EOF: u32 = 14;
const EMR_RECTANGLE: u32 = 43;
const EMR_COMMENT: u32 = 70;

fn emf_header(w: i32, h: i32) -> Vec<u8> {
    let mut hdr = vec![0u8; 88];
    hdr[0..4].copy_from_slice(&EMR_HEADER.to_le_bytes());
    hdr[4..8].copy_from_slice(&88u32.to_le_bytes());
    hdr[8..12].copy_from_slice(&0i32.to_le_bytes());
    hdr[12..16].copy_from_slice(&0i32.to_le_bytes());
    hdr[16..20].copy_from_slice(&w.to_le_bytes());
    hdr[20..24].copy_from_slice(&h.to_le_bytes());
    hdr[40..44].copy_from_slice(b" EMF");
    hdr
}

fn emf_record(itype: u32, payload: &[u8]) -> Vec<u8> {
    let padded = (payload.len() + 3) & !3;
    let size = (8 + padded) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&itype.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(payload);
    out.resize(size as usize, 0);
    out
}

/// Wrap one or more concatenated EMF+ records inside an `EMR_COMMENT("EMF+"...)` record.
fn emf_plus_comment(plus_records: &[Vec<u8>]) -> Vec<u8> {
    let mut data = b"EMF+".to_vec();
    for r in plus_records {
        data.extend_from_slice(r);
    }
    let mut payload = (data.len() as u32).to_le_bytes().to_vec();
    payload.extend_from_slice(&data);
    emf_record(EMR_COMMENT, &payload)
}

/// Build one EMF+ record (12-byte header + 4-byte-aligned payload).
fn plus_rec(rtype: u16, flags: u16, data: &[u8]) -> Vec<u8> {
    let data_size = data.len() as u32;
    let padded = (data.len() + 3) & !3;
    let size = (12 + padded) as u32;
    let mut out = Vec::with_capacity(size as usize);
    out.extend_from_slice(&rtype.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&data_size.to_le_bytes());
    out.extend_from_slice(data);
    out.resize(size as usize, 0);
    out
}

fn plus_header(dual: bool) -> Vec<u8> {
    let mut data = Vec::with_capacity(16);
    data.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    data.extend_from_slice(&1u32.to_le_bytes()); // EmfPlusFlags
    data.extend_from_slice(&96u32.to_le_bytes()); // LogicalDpiX
    data.extend_from_slice(&96u32.to_le_bytes()); // LogicalDpiY
    plus_rec(0x4001, u16::from(dual), &data)
}

fn plus_eof() -> Vec<u8> {
    plus_rec(0x4002, 0, &[])
}

fn build_emf(records: &[Vec<u8>]) -> Vec<u8> {
    let mut buf = emf_header(200, 200);
    for r in records {
        buf.extend_from_slice(r);
    }
    buf.extend(emf_record(EMR_EOF, &[0u8; 12]));
    buf
}

fn solid_brush_obj(id: u16, argb: u32) -> Vec<u8> {
    let mut data = Vec::with_capacity(12);
    data.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    data.extend_from_slice(&0u32.to_le_bytes()); // BrushTypeSolidColor
    data.extend_from_slice(&argb.to_le_bytes());
    plus_rec(0x4008, (0x01 << 8) | (id & 0xFF), &data)
}

fn dashed_pen_obj(id: u16, width: f32, line_style: u32, argb: u32) -> Vec<u8> {
    let mut data = Vec::new();
    data.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    data.extend_from_slice(&0u32.to_le_bytes()); // Type
    data.extend_from_slice(&0x0020u32.to_le_bytes()); // PenDataFlags: LineStyle
    data.extend_from_slice(&0u32.to_le_bytes()); // PenUnit
    data.extend_from_slice(&width.to_le_bytes());
    data.extend_from_slice(&line_style.to_le_bytes()); // optional LineStyle
                                                       // Inline EmfPlusBrush (SolidColor)
    data.extend_from_slice(&0xDBC0_1002u32.to_le_bytes());
    data.extend_from_slice(&0u32.to_le_bytes());
    data.extend_from_slice(&argb.to_le_bytes());
    plus_rec(0x4008, (0x02 << 8) | (id & 0xFF), &data)
}

fn f32s(vals: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 4);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

fn i16s(vals: &[i16]) -> Vec<u8> {
    let mut out = Vec::with_capacity(vals.len() * 2);
    for &v in vals {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

#[test]
fn fill_and_draw_rects_inline_and_object_brushes_and_pens() {
    // FillRects with inline ARGB red (0xFFFF0000) and compressed i16 rect (10,20,30,40).
    let mut fill_inline = Vec::new();
    fill_inline.extend_from_slice(&0xFFFF_0000u32.to_le_bytes());
    fill_inline.extend_from_slice(&1u32.to_le_bytes());
    fill_inline.extend_from_slice(&i16s(&[10, 20, 30, 40]));

    // DrawRects using dashed blue pen at slot 2 with float rect (50.0, 60.0, 25.0, 15.0).
    let mut draw_rect = Vec::new();
    draw_rect.extend_from_slice(&1u32.to_le_bytes());
    draw_rect.extend_from_slice(&f32s(&[50.0, 60.0, 25.0, 15.0]));

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        dashed_pen_obj(2, 2.5, 1, 0xFF00_00FF), // PS_DASH, blue
        plus_rec(0x400A, 0x8000 | 0x4000, &fill_inline),
        plus_rec(0x400B, 2, &draw_rect),
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty(), "{:?}", rec.unsupported);
    assert_eq!(rec.primitives.len(), 2);

    let Primitive::Rectangle {
        bounds: b0,
        pen: None,
        brush: Some(br0),
    } = rec.primitives[0]
    else {
        panic!("expected filled rect, got {:?}", rec.primitives[0]);
    };
    assert_eq!(
        b0,
        Rect {
            left: 10.0,
            top: 20.0,
            right: 40.0,
            bottom: 60.0,
        }
    );
    assert_eq!(
        br0,
        Brush {
            color: Color::rgb(255, 0, 0)
        }
    );

    let Primitive::Rectangle {
        bounds: b1,
        pen: Some(p1),
        brush: None,
    } = rec.primitives[1]
    else {
        panic!("expected stroked rect, got {:?}", rec.primitives[1]);
    };
    assert_eq!(
        b1,
        Rect {
            left: 50.0,
            top: 60.0,
            right: 75.0,
            bottom: 75.0,
        }
    );
    assert_eq!(p1.style, PenStyle::Dash);
    assert_eq!(p1.color, Color::rgb(0, 0, 255));
    assert!((p1.width - 2.5).abs() < 1e-6);
}

#[test]
fn fill_polygon_draw_lines_open_and_closed_and_ellipses() {
    // FillPolygon using brush slot 1 (green) and 3 compressed points.
    let mut fp = Vec::new();
    fp.extend_from_slice(&1u32.to_le_bytes()); // BrushId = 1
    fp.extend_from_slice(&3u32.to_le_bytes());
    fp.extend_from_slice(&i16s(&[0, 0, 20, 0, 10, 20]));

    // DrawLines open (pen 0) and closed (FLAG_CLOSED_LINES = 0x2000).
    let mut dl = Vec::new();
    dl.extend_from_slice(&3u32.to_le_bytes());
    dl.extend_from_slice(&f32s(&[1.0, 2.0, 5.0, 6.0, 9.0, 2.0]));

    // FillEllipse (inline magenta) and DrawEllipse (pen 0).
    let mut fe = Vec::new();
    fe.extend_from_slice(&0xFFFF_00FFu32.to_le_bytes());
    fe.extend_from_slice(&i16s(&[10, 10, 40, 20]));

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        dashed_pen_obj(0, 1.0, 0, 0xFF00_0000),
        solid_brush_obj(1, 0xFF00_8000),
        plus_rec(0x400C, 0x4000, &fp),
        plus_rec(0x400D, 0, &dl),
        plus_rec(0x400D, 0x2000, &dl),
        plus_rec(0x400E, 0x8000 | 0x4000, &fe),
        plus_rec(0x400F, 0x4000, &i16s(&[10, 10, 40, 20])),
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty());
    assert_eq!(rec.primitives.len(), 5);
    assert!(matches!(
        rec.primitives[0],
        Primitive::Polygon { brush: Some(_), .. }
    ));
    assert!(matches!(
        rec.primitives[1],
        Primitive::Polyline { pen: Some(_), .. }
    ));
    assert!(matches!(
        rec.primitives[2],
        Primitive::Polygon {
            pen: Some(_),
            brush: None,
            ..
        }
    ));
    assert!(matches!(
        rec.primitives[3],
        Primitive::Ellipse { brush: Some(_), .. }
    ));
    assert!(matches!(
        rec.primitives[4],
        Primitive::Ellipse { pen: Some(_), .. }
    ));
}

#[test]
fn emf_plus_dual_suppresses_legacy_gdi_drawing_until_getdc_or_eof() {
    let mut fill = Vec::new();
    fill.extend_from_slice(&0xFF11_2233u32.to_le_bytes());
    fill.extend_from_slice(&1u32.to_le_bytes());
    fill.extend_from_slice(&i16s(&[5, 5, 10, 10]));

    // Legacy GDI EMR_RECTANGLE (left, top, right, bottom as i32).
    let mut gdi_rect = Vec::new();
    for v in [0i32, 0, 50, 50] {
        gdi_rect.extend_from_slice(&v.to_le_bytes());
    }

    let emf = build_emf(&[
        emf_plus_comment(&[plus_header(true), plus_rec(0x400A, 0x8000 | 0x4000, &fill)]),
        // Suppressed duplicate GDI rectangle inside EmfPlusDual:
        emf_record(EMR_RECTANGLE, &gdi_rect),
        // EmfPlusGetDC yields back to GDI for the next record:
        emf_plus_comment(&[plus_rec(0x4004, 0, &[])]),
        emf_record(EMR_RECTANGLE, &gdi_rect),
        emf_plus_comment(&[plus_eof()]),
    ]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty());
    // Should contain 1 EMF+ rect + 1 GDI rect after GetDC (the duplicate GDI rect was skipped).
    assert_eq!(rec.primitives.len(), 2);
}

#[test]
fn path_with_lines_bezier_and_close_subpath_fill_and_draw() {
    // Path object at slot 3: Start(0,0), Line(20,0), Bezier((20,10),(10,20),(0,20)) + CloseSubpath.
    let mut path = Vec::new();
    path.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    path.extend_from_slice(&5u32.to_le_bytes()); // 5 points
    path.extend_from_slice(&0x4000u16.to_le_bytes()); // compressed i16
    path.extend_from_slice(&0u16.to_le_bytes()); // reserved
    path.extend_from_slice(&i16s(&[0, 0, 20, 0, 20, 10, 10, 20, 0, 20]));
    // PointTypes: 0=Start, 1=Line, 3=Bezier, 3=Bezier, 3|0x80=Bezier+Close
    path.extend_from_slice(&[0x00, 0x01, 0x03, 0x03, 0x83]);

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        dashed_pen_obj(1, 1.0, 0, 0xFF00_0000),
        plus_rec(0x4008, (0x03 << 8) | 3, &path),
        plus_rec(0x4014, 0x8000 | 3, &0xFFAA_BBCCu32.to_le_bytes()), // FillPath(3)
        plus_rec(0x4015, 3, &1u32.to_le_bytes()),                    // DrawPath(3) with pen 1
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty());
    assert_eq!(rec.primitives.len(), 2);
    let Primitive::Polygon {
        points,
        brush: Some(b),
        ..
    } = &rec.primitives[0]
    else {
        panic!("expected FillPath polygon");
    };
    assert_eq!(points.len(), 2 + 24); // Start + Line + 24 flattened Bezier steps
    assert_eq!(points[0], Point::new(0.0, 0.0));
    assert_eq!(*points.last().unwrap(), Point::new(0.0, 20.0));
    assert_eq!(b.color, Color::rgb(0xAA, 0xBB, 0xCC));
    assert!(matches!(
        rec.primitives[1],
        Primitive::Polygon {
            pen: Some(_),
            brush: None,
            ..
        }
    ));
}

#[test]
fn world_transforms_and_save_restore_affect_geometry() {
    let mut rect_data = Vec::new();
    rect_data.extend_from_slice(&0xFF00_0000u32.to_le_bytes());
    rect_data.extend_from_slice(&1u32.to_le_bytes());
    rect_data.extend_from_slice(&f32s(&[10.0, 10.0, 10.0, 10.0]));

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        plus_rec(0x4025, 0, &7u32.to_le_bytes()), // Save(7)
        plus_rec(0x402E, 0, &f32s(&[2.0, 2.0])),  // Scale(2, 2)
        plus_rec(0x402D, 0x2000, &f32s(&[5.0, 10.0])), // Post-translate(+5, +10)
        plus_rec(0x400A, 0x8000, &rect_data),     // (10..20) -> (25..45, 30..50)
        plus_rec(0x4026, 0, &7u32.to_le_bytes()), // Restore(7) -> identity
        plus_rec(0x400A, 0x8000, &rect_data),     // (10..20, 10..20)
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert_eq!(rec.primitives.len(), 2);
    let Primitive::Rectangle { bounds: b0, .. } = rec.primitives[0] else {
        panic!("expected transformed rect");
    };
    assert_eq!(
        b0,
        Rect {
            left: 25.0,
            top: 30.0,
            right: 45.0,
            bottom: 50.0,
        }
    );
    let Primitive::Rectangle { bounds: b1, .. } = rec.primitives[1] else {
        panic!("expected restored rect");
    };
    assert_eq!(
        b1,
        Rect {
            left: 10.0,
            top: 10.0,
            right: 20.0,
            bottom: 20.0,
        }
    );
}

#[test]
fn draw_string_and_driver_string_with_font_object() {
    // EmfPlusFont at slot 4: "Segoe UI", 14.0, Bold | Italic.
    let face: Vec<u16> = "Segoe UI".encode_utf16().collect();
    let mut font = Vec::new();
    font.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    font.extend_from_slice(&14.0f32.to_le_bytes()); // EmSize
    font.extend_from_slice(&3u32.to_le_bytes()); // UnitPoint
    font.extend_from_slice(&3i32.to_le_bytes()); // Bold(1) | Italic(2)
    font.extend_from_slice(&0u32.to_le_bytes()); // reserved
    font.extend_from_slice(&(face.len() as u32).to_le_bytes());
    for u in &face {
        font.extend_from_slice(&u.to_le_bytes());
    }

    // DrawString "Hi!" with inline red brush at layout (12, 34, 100, 20).
    let text1: Vec<u16> = "Hi!".encode_utf16().collect();
    let mut ds = Vec::new();
    ds.extend_from_slice(&0xFFFF_0000u32.to_le_bytes());
    ds.extend_from_slice(&0u32.to_le_bytes()); // FormatId
    ds.extend_from_slice(&(text1.len() as u32).to_le_bytes());
    ds.extend_from_slice(&f32s(&[12.0, 34.0, 100.0, 20.0]));
    for u in &text1 {
        ds.extend_from_slice(&u.to_le_bytes());
    }

    // DrawDriverString "OK" with CmapLookup (0x1) at (50, 60).
    let text2: Vec<u16> = "OK".encode_utf16().collect();
    let mut dds = Vec::new();
    dds.extend_from_slice(&0xFF00_00FFu32.to_le_bytes());
    dds.extend_from_slice(&1u32.to_le_bytes()); // CmapLookup
    dds.extend_from_slice(&0u32.to_le_bytes()); // MatrixPresent = 0
    dds.extend_from_slice(&(text2.len() as u32).to_le_bytes());
    for u in &text2 {
        dds.extend_from_slice(&u.to_le_bytes());
    }
    dds.extend_from_slice(&f32s(&[50.0, 60.0, 60.0, 60.0]));

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        plus_rec(0x4008, (0x06 << 8) | 4, &font),
        plus_rec(0x401C, 0x8000 | 4, &ds),
        plus_rec(0x4036, 0x8000 | 4, &dds),
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty());
    assert_eq!(rec.primitives.len(), 2);

    let Primitive::Text {
        text,
        position,
        font: f,
        color,
    } = &rec.primitives[0]
    else {
        panic!("expected DrawString");
    };
    assert_eq!(text, "Hi!");
    assert_eq!(*position, Point::new(12.0, 34.0));
    assert_eq!(f.face, "Segoe UI");
    assert_eq!(f.weight, 700);
    assert!(f.italic);
    assert_eq!(*color, Color::rgb(255, 0, 0));

    let Primitive::Text {
        text: t2,
        position: p2,
        color: c2,
        ..
    } = &rec.primitives[1]
    else {
        panic!("expected DrawDriverString");
    };
    assert_eq!(t2, "OK");
    assert_eq!(*p2, Point::new(50.0, 60.0));
    assert_eq!(*c2, Color::rgb(0, 0, 255));
}

#[test]
fn continued_image_object_and_draw_image_png() {
    // Build a compressed PNG EmfPlusImage payload and split it across two continued Object records.
    let mut img_payload = Vec::new();
    img_payload.extend_from_slice(&0xDBC0_1002u32.to_le_bytes()); // Version
    img_payload.extend_from_slice(&1u32.to_le_bytes()); // ImageDataTypeBitmap
    img_payload.extend_from_slice(&1i32.to_le_bytes()); // Width
    img_payload.extend_from_slice(&1i32.to_le_bytes()); // Height
    img_payload.extend_from_slice(&0i32.to_le_bytes()); // Stride
    img_payload.extend_from_slice(&0u32.to_le_bytes()); // PixelFormat
    img_payload.extend_from_slice(&1u32.to_le_bytes()); // BitmapDataTypeCompressed
    let fake_png = b"\x89PNG\r\n\x1a\nPAYLOAD";
    img_payload.extend_from_slice(fake_png);

    let total = img_payload.len() as u32;
    let mid = 20;
    let mut chunk1 = total.to_le_bytes().to_vec();
    chunk1.extend_from_slice(&img_payload[..mid]);
    let chunk2 = &img_payload[mid..];

    // DrawImage(slot 5) into compressed dest rect (10, 20, 60, 40).
    let mut draw_img = Vec::new();
    draw_img.extend_from_slice(&0u32.to_le_bytes()); // ImageAttributesId
    draw_img.extend_from_slice(&2u32.to_le_bytes()); // SrcUnit = Pixel
    draw_img.extend_from_slice(&f32s(&[0.0, 0.0, 1.0, 1.0])); // SrcRectF
    draw_img.extend_from_slice(&i16s(&[10, 20, 60, 40])); // DestRect

    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        plus_rec(0x4008, 0x8000 | (0x05 << 8) | 5, &chunk1),
        plus_rec(0x4008, (0x05 << 8) | 5, chunk2),
        plus_rec(0x401A, 0x4000 | 5, &draw_img),
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert!(rec.unsupported.is_empty());
    assert_eq!(rec.primitives.len(), 1);
    let Primitive::Image { bounds, bitmap } = &rec.primitives[0] else {
        panic!("expected Image");
    };
    assert_eq!(
        *bounds,
        Rect {
            left: 10.0,
            top: 20.0,
            right: 70.0,
            bottom: 60.0,
        }
    );
    assert_eq!(bitmap.format, BitmapFormat::Png);
    assert_eq!(bitmap.bytes, fake_png);
}

#[test]
fn clear_fills_bounds_and_unrecognized_record_flags_unsupported() {
    let emf = build_emf(&[emf_plus_comment(&[
        plus_header(false),
        plus_rec(0x4009, 0, &0xFFFF_FFFFu32.to_le_bytes()), // Clear white
        plus_rec(0x4018, 0, &[0u8; 8]), // DrawCurve (not yet implemented) -> flags Feature::EmfPlus
        plus_eof(),
    ])]);

    let rec = collect_emf(&emf).unwrap();
    assert_eq!(rec.unsupported, vec![Feature::EmfPlus]);
    assert_eq!(rec.primitives.len(), 1);
    let Primitive::Rectangle {
        bounds,
        brush: Some(b),
        ..
    } = rec.primitives[0]
    else {
        panic!("expected Clear rectangle");
    };
    assert_eq!(
        bounds,
        Rect {
            left: 0.0,
            top: 0.0,
            right: 200.0,
            bottom: 200.0,
        }
    );
    assert_eq!(b.color, Color::WHITE);
}
