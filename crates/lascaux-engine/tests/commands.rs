use std::time::Instant;

use lascaux_engine::{
    Command, DEFAULT_HISTORY_BUDGET, Document, DocumentError, EngineError, LayerId, MAX_PIXELS,
    PaintError, Revision, Rgba, Selection, SelectionError, SelectionMode, Session, Stroke,
    StrokeTool, command_from_json, paint_stroke, png_bytes,
};

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba { r, g, b, a }
}

fn document_with(rows: &[&[Rgba]]) -> Document {
    let height = u32::try_from(rows.len()).unwrap();
    let width = u32::try_from(rows.first().unwrap().len()).unwrap();
    let mut document = Document::new(width, height).unwrap();
    let id = document.layer_ids().next().unwrap();
    for (y, row) in rows.iter().enumerate() {
        for (x, color) in row.iter().enumerate() {
            document
                .set_pixel(
                    id,
                    u32::try_from(x).unwrap(),
                    u32::try_from(y).unwrap(),
                    *color,
                )
                .unwrap();
        }
    }
    document
}

fn assert_canvas(document: &Document, rows: &[&[Rgba]]) {
    let height = u32::try_from(rows.len()).unwrap();
    let width = u32::try_from(rows.first().unwrap().len()).unwrap();
    assert_eq!(document.width(), width);
    assert_eq!(document.height(), height);
    let id = document.layer_ids().next().unwrap();
    for (y, row) in rows.iter().enumerate() {
        assert_eq!(row.len(), rows[0].len(), "row {y}");
        for (x, color) in row.iter().enumerate() {
            assert_eq!(
                document
                    .pixel(id, u32::try_from(x).unwrap(), u32::try_from(y).unwrap())
                    .unwrap(),
                Some(*color),
                "pixel {x},{y}"
            );
        }
    }
}

fn with_top_layer(mut document: Document, rows: &[&[Rgba]]) -> Document {
    let id = document.add_layer();
    for (y, row) in rows.iter().enumerate() {
        for (x, color) in row.iter().enumerate() {
            document
                .set_pixel(
                    id,
                    u32::try_from(x).unwrap(),
                    u32::try_from(y).unwrap(),
                    *color,
                )
                .unwrap();
        }
    }
    document
}

fn assert_layer_pixels(document: &Document, layer: usize, rows: &[&[Rgba]]) {
    let id = document.layer_ids().nth(layer).unwrap();
    for (y, row) in rows.iter().enumerate() {
        assert_eq!(row.len(), rows[0].len(), "layer {layer} row {y}");
        for (x, color) in row.iter().enumerate() {
            assert_eq!(
                document
                    .pixel(id, u32::try_from(x).unwrap(), u32::try_from(y).unwrap())
                    .unwrap(),
                Some(*color),
                "layer {layer} pixel {x},{y}"
            );
        }
    }
}

fn colors(document: &Document) -> Vec<Rgba> {
    let id = document.layer_ids().next().unwrap();
    let mut colors = Vec::new();
    for y in 0..document.height() {
        for x in 0..document.width() {
            colors.push(document.pixel(id, x, y).unwrap().unwrap());
        }
    }
    colors
}

fn square() -> Document {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    document_with(&[&[a, b], &[c, d]])
}

#[test]
fn resize_undo_and_redo_restore_pixels_and_size() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let mut session = Session::new(document_with(&[&[a, b], &[c, d]]));

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);

    session.execute(Command::Redo).unwrap();
    assert_canvas(session.document(), &[&[a]]);
}

#[test]
fn rotate_swaps_sides_and_negative_matches_two_seventy() {
    let a = rgba(1, 0, 0, 255);
    let b = rgba(2, 0, 0, 255);
    let c = rgba(3, 0, 0, 255);
    let d = rgba(4, 0, 0, 255);
    let e = rgba(5, 0, 0, 255);
    let f = rgba(6, 0, 0, 255);
    let source: [&[Rgba]; 3] = [&[a, b], &[c, d], &[e, f]];
    let clockwise: [&[Rgba]; 2] = [&[e, c, a], &[f, d, b]];
    let counter: [&[Rgba]; 2] = [&[b, d, f], &[a, c, e]];

    let mut session = Session::new(document_with(&source));
    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    assert_canvas(session.document(), &clockwise);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &source);

    session.execute(Command::Redo).unwrap();
    assert_canvas(session.document(), &clockwise);

    let mut negative = Session::new(document_with(&source));
    negative
        .execute(Command::Rotate { degrees: -90.0 })
        .unwrap();
    assert_canvas(negative.document(), &counter);

    let mut two_seventy = Session::new(document_with(&source));
    two_seventy
        .execute(Command::Rotate { degrees: 270.0 })
        .unwrap();
    assert_canvas(two_seventy.document(), &counter);

    let mut full_turn = Session::new(document_with(&source));
    full_turn
        .execute(Command::Rotate { degrees: 360.0 })
        .unwrap();
    assert_canvas(full_turn.document(), &source);
    full_turn.execute(Command::Undo).unwrap();
    assert_canvas(full_turn.document(), &source);
    assert_eq!(
        full_turn.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn invalid_degrees_and_radius_leave_document_and_history() {
    let mut session = Session::new(square());
    let original = colors(session.document());

    session
        .execute(Command::Resize {
            width: 3,
            height: 5,
        })
        .unwrap();
    assert_eq!(
        (session.document().width(), session.document().height()),
        (3, 5)
    );
    let wide = colors(session.document());

    session
        .execute(Command::Resize {
            width: 1,
            height: 4,
        })
        .unwrap();
    assert_eq!(
        (session.document().width(), session.document().height()),
        (1, 4)
    );
    let thin = colors(session.document());

    session.execute(Command::Undo).unwrap();
    assert_eq!(colors(session.document()), wide);

    for degrees in [45.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0e20] {
        assert_eq!(
            session.execute(Command::Rotate { degrees }).unwrap_err(),
            EngineError::InvalidDegrees,
            "degrees {degrees}"
        );
        assert_eq!(colors(session.document()), wide);
        assert_eq!(
            (session.document().width(), session.document().height()),
            (3, 5)
        );
    }

    assert_eq!(
        session
            .execute(Command::GaussianBlur { radius: -1.0 })
            .unwrap_err(),
        EngineError::Document(DocumentError::InvalidRadius)
    );
    assert_eq!(colors(session.document()), wide);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (3, 5)
    );

    session.execute(Command::Undo).unwrap();
    assert_eq!(
        (session.document().width(), session.document().height()),
        (2, 2)
    );
    assert_eq!(colors(session.document()), original);

    session.execute(Command::Redo).unwrap();
    assert_eq!(colors(session.document()), wide);

    session.execute(Command::Redo).unwrap();
    assert_eq!(colors(session.document()), thin);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (1, 4)
    );

    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(colors(session.document()), thin);
}

#[test]
fn an_excessive_blur_leaves_document_and_history() {
    let mut session = Session::new(square());
    session
        .execute(Command::Resize {
            width: 3,
            height: 5,
        })
        .unwrap();
    let wide = colors(session.document());
    let revision = session.revision();

    for radius in [65_537.0, 1.0e20, f32::MAX] {
        assert_eq!(
            session
                .execute(Command::GaussianBlur { radius })
                .unwrap_err(),
            EngineError::Document(DocumentError::ExcessiveBlur),
            "radius {radius}"
        );
        assert_eq!(session.revision(), revision);
        assert_eq!(colors(session.document()), wide);
        assert_eq!(
            (session.document().width(), session.document().height()),
            (3, 5)
        );
    }

    session.execute(Command::Undo).unwrap();
    assert_eq!(
        (session.document().width(), session.document().height()),
        (2, 2)
    );
    session.execute(Command::Redo).unwrap();
    assert_eq!(colors(session.document()), wide);
    assert_eq!(session.revision(), revision);
}

#[test]
fn resize_after_undo_discards_redo() {
    let mut session = Session::new(square());
    let original = colors(session.document());
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(colors(session.document()), original);

    session
        .execute(Command::Resize {
            width: 4,
            height: 5,
        })
        .unwrap();
    session.execute(Command::Undo).unwrap();
    assert_eq!(
        (session.document().width(), session.document().height()),
        (2, 2)
    );
    assert_eq!(colors(session.document()), original);

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[rgba(10, 20, 30, 40)]]);

    session.execute(Command::Undo).unwrap();
    assert_eq!(colors(session.document()), original);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn replace_document_clears_undo_and_redo() {
    let mut session = Session::new(square());
    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    session.execute(Command::Undo).unwrap();

    let replacement =
        document_with(&[&[rgba(7, 8, 9, 255), rgba(1, 2, 3, 255), rgba(4, 5, 6, 255)]]);
    let expected = colors(&replacement);
    session.replace_document(replacement);

    assert_eq!(colors(session.document()), expected);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(colors(session.document()), expected);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (3, 1)
    );
}

#[test]
fn revision_changes_on_success_and_holds_on_failure() {
    let mut session = Session::new(square());
    let start = session.revision();

    assert!(session.execute(Command::Rotate { degrees: 45.0 }).is_err());
    assert!(session.execute(Command::Undo).is_err());
    assert!(session.execute(Command::Redo).is_err());
    assert_eq!(session.revision(), start);

    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    let rotated = session.revision();
    assert_ne!(rotated, start);

    session
        .execute(Command::GaussianBlur { radius: 0.0 })
        .unwrap();
    let blurred = session.revision();
    assert_ne!(blurred, start);
    assert_ne!(blurred, rotated);

    assert!(
        session
            .execute(Command::GaussianBlur { radius: -1.0 })
            .is_err()
    );
    assert_eq!(session.revision(), blurred);
}

#[test]
fn undo_and_redo_return_the_stored_revisions() {
    let mut session = Session::new(square());
    let start = session.revision();
    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    let rotated = session.revision();
    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    let resized = session.revision();

    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), rotated);
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), start);
    session.execute(Command::Redo).unwrap();
    assert_eq!(session.revision(), rotated);
    session.execute(Command::Redo).unwrap();
    assert_eq!(session.revision(), resized);
}

#[test]
fn new_states_never_reuse_an_earlier_revision() {
    let mut session = Session::new(square());
    let mut seen: Vec<Revision> = vec![session.revision()];
    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    seen.push(session.revision());
    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    seen.push(session.revision());

    session.execute(Command::Undo).unwrap();
    session.execute(Command::Rotate { degrees: 180.0 }).unwrap();
    let after_undo = session.revision();
    assert!(!seen.contains(&after_undo), "{after_undo:?} in {seen:?}");
    seen.push(after_undo);

    session.replace_document(square());
    let replaced = session.revision();
    assert!(!seen.contains(&replaced), "{replaced:?} in {seen:?}");
    seen.push(replaced);

    session.replace_document(square());
    let replaced_again = session.revision();
    assert!(
        !seen.contains(&replaced_again),
        "{replaced_again:?} in {seen:?}"
    );
}

#[test]
fn command_from_json_parses_blur_and_resize() {
    let blur = command_from_json(r#"{"type":"gaussian_blur","radius":0}"#).unwrap();
    assert_eq!(blur, Command::GaussianBlur { radius: 0.0 });

    let mut session = Session::new(square());
    let before = colors(session.document());
    session.execute(blur).unwrap();
    assert_eq!(colors(session.document()), before);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (2, 2)
    );
    session.execute(Command::Undo).unwrap();
    assert_eq!(colors(session.document()), before);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );

    assert_eq!(
        command_from_json(r#"{"type":"resize","width":1,"height":1}"#).unwrap(),
        Command::Resize {
            width: 1,
            height: 1,
        }
    );
    assert_eq!(
        command_from_json(r#"{"type":"rotate","degrees":90}"#).unwrap(),
        Command::Rotate { degrees: 90.0 }
    );
    assert_eq!(
        command_from_json(r#"{"type":"undo"}"#).unwrap(),
        Command::Undo
    );
    assert_eq!(
        command_from_json(r#"{"type":"redo"}"#).unwrap(),
        Command::Redo
    );
}

#[test]
fn command_from_json_rejects_unknown_fields_and_types() {
    let samples = [
        r#"{"type":"resize","width":1,"height":1,"mode":"nearest"}"#,
        r#"{"type":"undo","steps":1}"#,
        r#"{"type":"crop"}"#,
        "[]",
        "{",
    ];
    for json in samples {
        assert!(
            matches!(command_from_json(json), Err(EngineError::InvalidCommand(_))),
            "{json}"
        );
    }
}

#[test]
fn command_from_json_rejects_missing_and_duplicate_fields() {
    let missing = [
        r#"{"type":"resize","width":1}"#,
        r#"{"type":"rename_layer","id":4}"#,
        r#"{"type":"insert_raster_layer","above":0,"x":0,"y":0,"width":1,"height":1,"name":"Dot"}"#,
        r#"{"type":"paint_stroke","id":1,"tool":"eraser","size":1,"opacity":1}"#,
        r#"{"type":"select_polygon","mode":"replace"}"#,
    ];
    for json in missing {
        let EngineError::InvalidCommand(message) = command_from_json(json).unwrap_err() else {
            panic!("{json}");
        };
        assert!(message.contains("missing field"), "{json}: {message}");
    }

    let duplicates = [
        r#"{"type":"resize","width":1,"width":2,"height":1}"#,
        r#"{"type":"rename_layer","id":4,"id":5,"name":"Sky"}"#,
        r#"{"type":"insert_raster_layer","above":0,"x":0,"y":0,"width":1,"height":1,"pixels":[[0,0,0,255]],"name":"Dot","opacity":0.5,"opacity":1}"#,
    ];
    for json in duplicates {
        let EngineError::InvalidCommand(message) = command_from_json(json).unwrap_err() else {
            panic!("{json}");
        };
        assert!(message.contains("duplicate field"), "{json}: {message}");
    }
}

#[test]
fn parameterless_undo_and_redo_parse_and_run() {
    let undo = command_from_json(r#"{"type":"undo"}"#).unwrap();
    let redo = command_from_json(r#"{"type":"redo"}"#).unwrap();
    assert_eq!(undo, Command::Undo);
    assert_eq!(redo, Command::Redo);

    let mut session = Session::new(document_with(&[&[rgba(1, 2, 3, 255)]]));
    session
        .execute(command_from_json(r#"{"type":"add_layer"}"#).unwrap())
        .unwrap();
    assert_eq!(session.document().layer_ids().count(), 2);

    session.execute(undo).unwrap();
    assert_eq!(session.document().layer_ids().count(), 1);
    session.execute(redo).unwrap();
    assert_eq!(session.document().layer_ids().count(), 2);

    for json in [
        r#"{"type":"undo","steps":1}"#,
        r#"{"type":"redo","steps":1}"#,
        r#"{"type":"add_layer","name":"x"}"#,
        r#"{"type":"deselect","reason":"none"}"#,
    ] {
        assert!(
            matches!(command_from_json(json), Err(EngineError::InvalidCommand(_))),
            "{json}"
        );
    }
}

#[test]
fn insert_raster_pixels_parse_directly_into_tuples() {
    let size = 256u32;
    let mut session = Session::new(Document::new(size, size).unwrap());
    let bottom = only_id(session.document());
    let json = raster_layer_json(size, bottom.raw());
    let command = command_from_json(&json).unwrap();
    let Command::InsertRasterLayer {
        width,
        height,
        pixels,
        ..
    } = &command
    else {
        panic!("{command:?}");
    };
    assert_eq!((*width, *height), (size, size));
    assert_eq!(pixels.len(), (size * size) as usize);
    assert_eq!(pixels[0], [9, 8, 7, 255]);

    session.execute(command).unwrap();
    let imported = other_id(session.document(), bottom);
    assert_eq!(
        session.document().pixel(imported, 0, 0).unwrap(),
        Some(rgba(9, 8, 7, 255))
    );
    assert_eq!(
        session
            .document()
            .pixel(imported, size - 1, size - 1)
            .unwrap(),
        Some(rgba(9, 8, 7, 255))
    );
}

#[test]
#[ignore]
fn insert_raster_json_peak_memory() {
    // Prints one line per size so peak memory can be compared across runs:
    //   cargo test -p lascaux-engine -- --ignored insert_raster_json_peak_memory --nocapture
    // VmHWM is the process high-water mark, so run this test alone.
    println!("size\tpixels\tjson_bytes\ttyped_bytes\tparse_ms\tpeak_rss_kb");
    for size in [64u32, 512, 2048, 4096] {
        let json = raster_layer_json(size, 1);
        let start = Instant::now();
        let command = command_from_json(&json).unwrap();
        let parse_ms = start.elapsed().as_secs_f64() * 1_000.0;
        let pixels = match &command {
            Command::InsertRasterLayer { pixels, .. } => pixels.len(),
            other => panic!("{other:?}"),
        };
        assert_eq!(pixels, (size * size) as usize);
        println!(
            "{size}\t{pixels}\t{}\t{}\t{parse_ms:.1}\t{}",
            json.len(),
            pixels * std::mem::size_of::<[u8; 4]>(),
            peak_rss_kb()
                .map(|kb| kb.to_string())
                .unwrap_or_else(|| "n/a".to_string()),
        );
    }

    // A payload past the core's raster limit fails during parsing, before the
    // typed vector can grow past what any document could hold.
    let mut json = String::with_capacity(((MAX_PIXELS + 1) * 12) as usize + 128);
    json.push_str(
        r#"{"type":"insert_raster_layer","above":0,"x":0,"y":0,"width":1,"height":1,"pixels":["#,
    );
    json.push_str("[9,8,7,255]");
    for _ in 1..=MAX_PIXELS {
        json.push_str(",[9,8,7,255]");
    }
    json.push_str(r#"],"name":"TooBig"}"#);
    let error = command_from_json(&json).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("pixels exceed the maximum of {MAX_PIXELS}")),
        "{error}"
    );
}

fn raster_layer_json(size: u32, above: u64) -> String {
    let tuples = (size * size) as usize;
    let mut json = String::with_capacity(tuples * 12 + 128);
    json.push_str(&format!(
        r#"{{"type":"insert_raster_layer","above":{above},"x":0,"y":0,"width":{size},"height":{size},"pixels":["#
    ));
    json.push_str("[9,8,7,255]");
    for _ in 1..tuples {
        json.push_str(",[9,8,7,255]");
    }
    json.push_str(r#"],"name":"Raster"}"#);
    json
}

fn peak_rss_kb() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("VmHWM:")
            .and_then(|value| value.trim().strip_suffix(" kB"))
            .and_then(|value| value.parse().ok())
    })
}

#[test]
fn history_budget_drops_oldest_undo_states() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let mut session = Session::with_history_budget(document_with(&[&[a, b], &[c, d]]), 16);

    session
        .execute(Command::Resize {
            width: 3,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a, a, b]]);

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a]]);

    session
        .execute(Command::Resize {
            width: 4,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a, a, a, a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a, a, b]]);

    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[a, a, b]]);
}

#[test]
fn snapshot_larger_than_the_budget_is_not_kept() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let mut session = Session::with_history_budget(document_with(&[&[a, b], &[c, d]]), 15);

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a]]);

    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[a]]);
}

#[test]
fn failed_command_does_not_evict_history() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let mut session = Session::with_history_budget(document_with(&[&[a, b], &[c, d]]), 20);

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    session
        .execute(Command::Resize {
            width: 3,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a, a, a]]);
    let pixels = colors(session.document());

    assert_eq!(
        session
            .execute(Command::Rotate { degrees: 1.0 })
            .unwrap_err(),
        EngineError::InvalidDegrees
    );
    assert_eq!(colors(session.document()), pixels);
    assert_canvas(session.document(), &[&[a, a, a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);

    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);
}

#[test]
fn edit_clears_redo_before_the_history_budget() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let mut session = Session::with_history_budget(document_with(&[&[a, b], &[c, d]]), 16);

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);

    session
        .execute(Command::Resize {
            width: 3,
            height: 1,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[a, a, b]]);
    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[a, a, b]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);

    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &[&[a, b], &[c, d]]);
}

#[test]
fn undo_does_not_drop_redo_over_the_budget() {
    let color = rgba(9, 8, 7, 6);
    let mut session = Session::with_history_budget(document_with(&[&[color]]), 10);

    session
        .execute(Command::Resize {
            width: 2,
            height: 2,
        })
        .unwrap();
    assert_canvas(session.document(), &[&[color, color], &[color, color]]);

    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &[&[color]]);

    session.execute(Command::Redo).unwrap();
    assert_canvas(session.document(), &[&[color, color], &[color, color]]);
}

#[test]
fn history_budget_counts_every_layer() {
    let a = rgba(10, 20, 30, 40);
    let b = rgba(50, 60, 70, 80);
    let c = rgba(90, 100, 110, 120);
    let d = rgba(130, 140, 150, 160);
    let e = rgba(1, 2, 3, 4);
    let f = rgba(5, 6, 7, 8);
    let g = rgba(9, 10, 11, 12);
    let h = rgba(13, 14, 15, 16);
    let bottom: [&[Rgba]; 2] = [&[a, b], &[c, d]];
    let top: [&[Rgba]; 2] = [&[e, f], &[g, h]];
    let document = with_top_layer(document_with(&bottom), &top);

    let mut session = Session::with_history_budget(document.clone(), 32);
    for _ in 0..3 {
        session
            .execute(Command::Resize {
                width: 2,
                height: 2,
            })
            .unwrap();
        assert_canvas(session.document(), &bottom);
        assert_layer_pixels(session.document(), 1, &top);
    }
    session.execute(Command::Undo).unwrap();
    assert_canvas(session.document(), &bottom);
    assert_layer_pixels(session.document(), 1, &top);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(session.document(), &bottom);
    assert_layer_pixels(session.document(), 1, &top);

    let mut tight = Session::with_history_budget(document, 31);
    tight
        .execute(Command::Resize {
            width: 2,
            height: 2,
        })
        .unwrap();
    assert_canvas(tight.document(), &bottom);
    assert_layer_pixels(tight.document(), 1, &top);
    assert_eq!(
        tight.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_canvas(tight.document(), &bottom);
    assert_layer_pixels(tight.document(), 1, &top);
}

#[test]
fn history_budget_returns_the_configured_limit() {
    let session = Session::with_history_budget(square(), 32);
    assert_eq!(session.history_budget(), 32);

    let session = Session::new(square());
    assert_eq!(session.history_budget(), DEFAULT_HISTORY_BUDGET);
}

#[test]
fn set_history_budget_drops_states_that_no_longer_fit() {
    let mut session = Session::with_history_budget(square(), 1_000_000);
    session.execute(Command::AddLayer).unwrap();
    session.execute(Command::Undo).unwrap();
    session.set_history_budget(0);
    assert_eq!(
        session.execute(Command::Redo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

fn layer_ids(document: &Document) -> Vec<LayerId> {
    document.layer_ids().collect()
}

fn only_id(document: &Document) -> LayerId {
    let mut ids = document.layer_ids();
    let id = ids.next().unwrap();
    assert!(ids.next().is_none());
    id
}

fn composite_pixel(document: &Document) -> [u8; 4] {
    let bytes = document.composite_rgba8();
    [bytes[0], bytes[1], bytes[2], bytes[3]]
}

#[test]
fn layer_commands_undo_and_redo() {
    let mut session = Session::new(square());
    let bottom = only_id(session.document());
    let original = colors(session.document());

    session.execute(Command::AddLayer).unwrap();
    let added = layer_ids(session.document())[1];
    assert_eq!(layer_ids(session.document()), vec![bottom, added]);
    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom]);
    assert_eq!(colors(session.document()), original);
    session.execute(Command::Redo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, added]);

    session
        .execute(Command::DuplicateLayer { id: bottom })
        .unwrap();
    let copy = layer_ids(session.document())
        .into_iter()
        .find(|id| *id != bottom && *id != added)
        .unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, copy, added]);
    assert_eq!(session.document().layer_name(copy).unwrap(), "Layer 1 copy");
    assert_eq!(colors_of(session.document(), copy), original);
    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, added]);
    session.execute(Command::Redo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, copy, added]);
    assert_eq!(colors_of(session.document(), copy), original);

    session
        .execute(Command::RenameLayer {
            id: copy,
            name: "Sky".into(),
        })
        .unwrap();
    assert_eq!(session.document().layer_name(copy).unwrap(), "Sky");
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().layer_name(copy).unwrap(), "Layer 1 copy");
    session.execute(Command::Redo).unwrap();
    assert_eq!(session.document().layer_name(copy).unwrap(), "Sky");

    session
        .execute(Command::MoveLayer { id: copy, index: 0 })
        .unwrap();
    assert_eq!(layer_ids(session.document()), vec![copy, bottom, added]);
    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, copy, added]);
    session.execute(Command::Redo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![copy, bottom, added]);

    session.execute(Command::DeleteLayer { id: added }).unwrap();
    assert_eq!(layer_ids(session.document()), vec![copy, bottom]);
    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![copy, bottom, added]);
    session.execute(Command::Redo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![copy, bottom]);

    session
        .execute(Command::SetLayerVisibility {
            id: copy,
            visible: false,
        })
        .unwrap();
    assert!(!session.document().is_visible(copy).unwrap());
    session.execute(Command::Undo).unwrap();
    assert!(session.document().is_visible(copy).unwrap());
    session.execute(Command::Redo).unwrap();
    assert!(!session.document().is_visible(copy).unwrap());

    session
        .execute(Command::SetLayerOpacity {
            id: bottom,
            opacity: 0.25,
        })
        .unwrap();
    assert_eq!(session.document().opacity(bottom).unwrap().value(), 0.25);
    let faded = session.revision();
    session
        .execute(Command::SetLayerOpacity {
            id: bottom,
            opacity: 0.25,
        })
        .unwrap();
    assert_eq!(session.revision(), faded);
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().opacity(bottom).unwrap().value(), 1.0);
    session.execute(Command::Redo).unwrap();
    assert_eq!(session.document().opacity(bottom).unwrap().value(), 0.25);
}

fn colors_of(document: &Document, id: LayerId) -> Vec<Rgba> {
    let mut colors = Vec::new();
    for y in 0..document.height() {
        for x in 0..document.width() {
            colors.push(document.pixel(id, x, y).unwrap().unwrap());
        }
    }
    colors
}

#[test]
fn rejected_layer_edits_leave_document_revision_and_both_stacks() {
    let mut session = Session::new(square());
    let id = only_id(session.document());
    let original = colors(session.document());
    session
        .execute(Command::RenameLayer {
            id,
            name: "Paint".into(),
        })
        .unwrap();
    let renamed = session.revision();
    session
        .execute(Command::SetLayerOpacity { id, opacity: 0.5 })
        .unwrap();
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), renamed);
    assert_eq!(session.document().layer_name(id).unwrap(), "Paint");
    assert_eq!(session.document().opacity(id).unwrap().value(), 1.0);

    let missing = LayerId::from_raw(id.raw() + 9);
    let failures = [
        (
            Command::DeleteLayer { id },
            EngineError::Document(DocumentError::LastLayer),
        ),
        (
            Command::DeleteLayer { id: missing },
            EngineError::Document(DocumentError::MissingLayer),
        ),
        (
            Command::RenameLayer {
                id,
                name: String::new(),
            },
            EngineError::Document(DocumentError::EmptyName),
        ),
        (
            Command::MoveLayer { id, index: 1 },
            EngineError::Document(DocumentError::LayerIndex),
        ),
        (
            Command::SetLayerOpacity { id, opacity: 1.5 },
            EngineError::Document(DocumentError::InvalidOpacity),
        ),
        (
            Command::SetLayerOpacity {
                id,
                opacity: f32::NAN,
            },
            EngineError::Document(DocumentError::InvalidOpacity),
        ),
    ];
    for (command, error) in failures {
        assert_eq!(session.execute(command).unwrap_err(), error);
        assert_eq!(session.revision(), renamed);
        assert_eq!(colors(session.document()), original);
        assert_eq!(session.document().layer_name(id).unwrap(), "Paint");
        assert_eq!(session.document().opacity(id).unwrap().value(), 1.0);
        assert_eq!(session.document().layer_ids().count(), 1);
    }

    session.execute(Command::Redo).unwrap();
    assert_eq!(session.document().opacity(id).unwrap().value(), 0.5);
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), renamed);
    assert_eq!(session.document().layer_name(id).unwrap(), "Paint");
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().layer_name(id).unwrap(), "Layer 1");
    assert_eq!(colors(session.document()), original);
}

#[test]
fn move_layer_changes_the_composite_and_undo_restores_it() {
    let mut document = Document::new(1, 1).unwrap();
    let bottom = only_id(&document);
    document
        .set_pixel(bottom, 0, 0, rgba(255, 0, 0, 255))
        .unwrap();
    let top = document.add_layer();
    document.set_pixel(top, 0, 0, rgba(0, 0, 255, 255)).unwrap();
    let mut session = Session::new(document);
    assert_eq!(composite_pixel(session.document()), [0, 0, 255, 255]);

    session
        .execute(Command::MoveLayer { id: top, index: 0 })
        .unwrap();
    assert_eq!(layer_ids(session.document()), vec![top, bottom]);
    assert_eq!(composite_pixel(session.document()), [255, 0, 0, 255]);

    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom, top]);
    assert_eq!(composite_pixel(session.document()), [0, 0, 255, 255]);
}

#[test]
fn layer_edits_without_new_pixels_stay_undoable_at_budget_zero() {
    let mut session = Session::with_history_budget(square(), 0);
    let id = only_id(session.document());
    session
        .execute(Command::RenameLayer {
            id,
            name: "A".into(),
        })
        .unwrap();
    session
        .execute(Command::RenameLayer {
            id,
            name: "B".into(),
        })
        .unwrap();
    session
        .execute(Command::SetLayerOpacity { id, opacity: 0.25 })
        .unwrap();
    session
        .execute(Command::SetLayerOpacity { id, opacity: 0.5 })
        .unwrap();

    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().opacity(id).unwrap().value(), 0.25);
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().opacity(id).unwrap().value(), 1.0);
    assert_eq!(session.document().layer_name(id).unwrap(), "B");
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().layer_name(id).unwrap(), "A");
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.document().layer_name(id).unwrap(), "Layer 1");

    session
        .execute(Command::Resize {
            width: 1,
            height: 1,
        })
        .unwrap();
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(
        (session.document().width(), session.document().height()),
        (1, 1)
    );
}

#[test]
fn command_from_json_round_trips_layer_commands() {
    let id = LayerId::from_raw(4);
    let commands = [
        Command::AddLayer,
        Command::DeleteLayer { id },
        Command::DuplicateLayer { id },
        Command::RenameLayer {
            id,
            name: "Sky".into(),
        },
        Command::MoveLayer { id, index: 2 },
        Command::SetLayerVisibility { id, visible: false },
        Command::SetLayerOpacity { id, opacity: 0.5 },
    ];
    for command in commands {
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(command_from_json(&json).unwrap(), command, "{json}");
        let value: serde_json::Value = serde_json::from_str(&json).unwrap();
        if value.get("id").is_some() {
            assert!(value["id"].is_number(), "{json}");
        }
        if value.get("index").is_some() {
            assert!(value["index"].is_u64(), "{json}");
        }
    }
    assert!(matches!(
        command_from_json(r#"{"type":"rename_layer","id":4,"name":"Sky","extra":true}"#),
        Err(EngineError::InvalidCommand(_))
    ));
}

#[test]
fn hiding_a_layer_exports_the_visible_stack_and_keeps_hidden_pixels() {
    let mut document = Document::new(1, 1).unwrap();
    let bottom = only_id(&document);
    document
        .set_pixel(bottom, 0, 0, rgba(255, 0, 0, 255))
        .unwrap();
    let top = document.add_layer();
    let blue = rgba(0, 0, 255, 255);
    document.set_pixel(top, 0, 0, blue).unwrap();

    let mut session = Session::new(document.clone());
    session
        .execute(Command::SetLayerVisibility {
            id: top,
            visible: false,
        })
        .unwrap();
    let mut other = Session::new(document);
    other
        .execute(Command::SetLayerVisibility {
            id: top,
            visible: false,
        })
        .unwrap();
    assert_eq!(
        png_bytes(session.document()).unwrap(),
        png_bytes(other.document()).unwrap()
    );
    assert_eq!(session.document().pixel(top, 0, 0).unwrap(), Some(blue));
    assert_eq!(composite_pixel(session.document()), [255, 0, 0, 255]);
}

#[test]
fn undo_branch_does_not_reuse_layer_ids() {
    let mut session = Session::new(Document::new(1, 1).unwrap());
    let original = only_id(session.document());

    session.execute(Command::AddLayer).unwrap();
    let first = other_id(session.document(), original);
    session.execute(Command::Undo).unwrap();
    session.execute(Command::AddLayer).unwrap();
    let second = other_id(session.document(), original);
    assert_ne!(first, second);
    session.execute(Command::Undo).unwrap();
    session.execute(Command::Redo).unwrap();
    assert_eq!(other_id(session.document(), original), second);
    assert!(!layer_ids(session.document()).contains(&first));

    session.execute(Command::Undo).unwrap();
    session
        .execute(Command::DuplicateLayer { id: original })
        .unwrap();
    let copy = other_id(session.document(), original);
    session.execute(Command::Undo).unwrap();
    session
        .execute(Command::DuplicateLayer { id: original })
        .unwrap();
    let again = other_id(session.document(), original);
    assert_ne!(copy, again);
    assert_ne!(again, first);
    assert_ne!(again, second);
    session.execute(Command::Undo).unwrap();
    session.execute(Command::Redo).unwrap();
    assert_eq!(other_id(session.document(), original), again);
    assert_eq!(
        session.document().layer_name(again).unwrap(),
        "Layer 1 copy"
    );
}

#[test]
fn replace_document_starts_a_new_layer_id_sequence() {
    let mut session = Session::new(Document::new(1, 1).unwrap());
    let original = only_id(session.document());
    session.execute(Command::AddLayer).unwrap();
    session.execute(Command::Undo).unwrap();
    session.execute(Command::AddLayer).unwrap();
    let branched = other_id(session.document(), original);
    assert!(branched.raw() > 2);

    session.replace_document(Document::new(1, 1).unwrap());
    let original = only_id(session.document());
    session.execute(Command::AddLayer).unwrap();
    let added = other_id(session.document(), original);
    assert_eq!(added.raw(), original.raw() + 1);
    assert_ne!(added, branched);
}

fn other_id(document: &Document, known: LayerId) -> LayerId {
    layer_ids(document)
        .into_iter()
        .find(|id| *id != known)
        .unwrap()
}

fn paint(id: LayerId, tool: StrokeTool, points: Vec<[f32; 2]>) -> Command {
    Command::PaintStroke {
        id,
        tool,
        color: match tool {
            StrokeTool::Brush => Some([0, 0, 255]),
            StrokeTool::Eraser => None,
        },
        size: 1.0,
        opacity: 1.0,
        points,
    }
}

#[test]
fn one_stroke_is_one_undo_and_leaves_the_other_layer() {
    let mut document = Document::new(5, 1).unwrap();
    let bottom = only_id(&document);
    let kept = rgba(9, 9, 9, 255);
    for x in 0..5 {
        document.set_pixel(bottom, x, 0, kept).unwrap();
    }
    let top = document.add_layer();
    let mut session = Session::new(document);
    let before = session.revision();

    session
        .execute(paint(top, StrokeTool::Brush, vec![[0.5, 0.5], [4.5, 0.5]]))
        .unwrap();
    assert_ne!(session.revision(), before);
    for x in 0..5 {
        assert_eq!(
            session.document().pixel(top, x, 0).unwrap(),
            Some(rgba(0, 0, 255, 255)),
            "{x}"
        );
        assert_eq!(session.document().pixel(bottom, x, 0).unwrap(), Some(kept));
    }

    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), before);
    assert_eq!(
        session.document().pixel(top, 2, 0).unwrap(),
        Some(Rgba::TRANSPARENT)
    );
    session.execute(Command::Redo).unwrap();
    assert_eq!(
        session.document().pixel(top, 2, 0).unwrap(),
        Some(rgba(0, 0, 255, 255))
    );

    let painted = session.revision();
    session
        .execute(paint(top, StrokeTool::Eraser, vec![[2.5, 0.5]]))
        .unwrap();
    assert_eq!(
        session.document().pixel(top, 2, 0).unwrap(),
        Some(Rgba::TRANSPARENT)
    );
    assert_eq!(
        session.document().pixel(top, 0, 0).unwrap(),
        Some(rgba(0, 0, 255, 255))
    );
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), painted);
}

#[test]
fn a_stroke_that_changes_nothing_keeps_the_revision() {
    let mut session = Session::new(Document::new(2, 2).unwrap());
    let id = only_id(session.document());
    let revision = session.revision();
    let mut clear = paint(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    let Command::PaintStroke { opacity, .. } = &mut clear else {
        panic!("paint");
    };
    *opacity = 0.0;
    session.execute(clear).unwrap();
    assert_eq!(session.revision(), revision);
    session.execute(Command::Undo).unwrap_err();

    let outside = paint(id, StrokeTool::Brush, vec![[-8.0, -8.0]]);
    session.execute(outside).unwrap();
    assert_eq!(session.revision(), revision);
}

#[test]
fn paint_stroke_json_round_trips_and_rejects_a_brush_without_color() {
    let id = LayerId::from_raw(3);
    let brush = Command::PaintStroke {
        id,
        tool: StrokeTool::Brush,
        color: Some([8, 16, 32]),
        size: 3.5,
        opacity: 0.5,
        points: vec![[0.5, 1.0], [2.0, 1.5]],
    };
    let eraser = Command::PaintStroke {
        id,
        tool: StrokeTool::Eraser,
        color: None,
        size: 2.0,
        opacity: 1.0,
        points: vec![[1.0, 1.0]],
    };
    for command in [brush, eraser] {
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(command_from_json(&json).unwrap(), command, "{json}");
    }
    assert!(matches!(
        command_from_json(
            r#"{"type":"paint_stroke","id":3,"tool":"brush","size":1,"opacity":1,"points":[[0.5,0.5]]}"#
        ),
        Err(EngineError::InvalidCommand(_))
    ));
    assert!(matches!(
        command_from_json(
            r#"{"type":"paint_stroke","id":3,"tool":"eraser","color":[0,0,0],"size":1,"opacity":1,"points":[[0.5,0.5]]}"#
        ),
        Err(EngineError::InvalidCommand(_))
    ));
    let mut session = Session::new(Document::new(1, 1).unwrap());
    let revision = session.revision();
    let missing = Command::PaintStroke {
        id,
        tool: StrokeTool::Brush,
        color: None,
        size: 1.0,
        opacity: 1.0,
        points: vec![[0.5, 0.5]],
    };
    assert_eq!(
        session.execute(missing).unwrap_err(),
        EngineError::Paint(PaintError::MissingColor)
    );
    assert_eq!(
        session
            .execute(paint(
                LayerId::from_raw(99),
                StrokeTool::Brush,
                vec![[0.5, 0.5]]
            ))
            .unwrap_err(),
        EngineError::Paint(PaintError::Document(DocumentError::MissingLayer))
    );
    assert_eq!(session.revision(), revision);
}

#[test]
fn paint_stroke_rejects_an_explicit_null_color() {
    // `color: null` is distinct from an absent `color`. A brush requires an
    // `[r, g, b]` array, and the eraser does not accept `color` at all, so an
    // explicit `null` is invalid for both tools.
    for tool in ["brush", "eraser"] {
        let json = format!(
            r#"{{"type":"paint_stroke","id":3,"tool":"{tool}","color":null,"size":1,"opacity":1,"points":[[0.5,0.5]]}}"#
        );
        assert!(
            matches!(
                command_from_json(&json),
                Err(EngineError::InvalidCommand(_))
            ),
            "{json}"
        );
    }
}

#[test]
fn an_excessive_stroke_does_not_change_history() {
    let mut session = Session::new(Document::new(4, 1).unwrap());
    let id = only_id(session.document());
    let revision = session.revision();
    let pixels = png_bytes(session.document()).unwrap();

    let mut huge = paint(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    let Command::PaintStroke { size, .. } = &mut huge else {
        panic!("paint");
    };
    *size = 9_000.0;
    assert_eq!(
        session.execute(huge).unwrap_err(),
        EngineError::Paint(PaintError::ExcessiveStroke)
    );

    let mut many = paint(id, StrokeTool::Brush, vec![[0.5, 0.5]; 100_001]);
    let Command::PaintStroke { size, .. } = &mut many else {
        panic!("paint");
    };
    *size = 4.0;
    assert_eq!(
        session.execute(many).unwrap_err(),
        EngineError::Paint(PaintError::ExcessiveStroke)
    );
    assert_eq!(session.revision(), revision);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

fn select_rect(x: i32, y: i32, width: u32, height: u32) -> Command {
    Command::SelectRectangle {
        x,
        y,
        width,
        height,
        mode: SelectionMode::Replace,
    }
}

fn active_samples(session: &Session) -> Vec<u8> {
    match session.selection() {
        Selection::Active(mask) => mask.samples().to_vec(),
        Selection::Inactive => panic!("selection is inactive"),
    }
}

#[test]
fn a_selection_keeps_the_revision_and_undo_restores_it_with_later_pixels() {
    let mut session = Session::new(Document::new(3, 2).unwrap());
    let id = only_id(session.document());
    let revision = session.revision();
    let pixels = png_bytes(session.document()).unwrap();

    session.execute(select_rect(0, 0, 2, 1)).unwrap();
    assert_eq!(session.revision(), revision);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    let selected = session.selection().clone();
    assert_eq!(active_samples(&session)[..2], [255, 255]);
    assert!(
        active_samples(&session)[2..]
            .iter()
            .all(|sample| *sample == 0)
    );

    session
        .execute(paint(id, StrokeTool::Brush, vec![[0.5, 0.5], [2.5, 0.5]]))
        .unwrap();
    assert_ne!(session.revision(), revision);
    assert_eq!(
        session.document().pixel(id, 0, 0).unwrap(),
        Some(rgba(0, 0, 255, 255))
    );
    assert_eq!(
        session.document().pixel(id, 2, 0).unwrap(),
        Some(Rgba::TRANSPARENT)
    );
    assert_eq!(session.selection(), &selected);

    session.execute(Command::Undo).unwrap();
    assert_eq!(session.revision(), revision);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    assert_eq!(session.selection(), &selected);

    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(session.revision(), revision);

    session.execute(Command::Redo).unwrap();
    assert_eq!(session.selection(), &selected);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    session.execute(Command::Redo).unwrap();
    assert_eq!(
        session.document().pixel(id, 0, 0).unwrap(),
        Some(rgba(0, 0, 255, 255))
    );
    assert_eq!(session.selection(), &selected);
}

#[test]
fn an_empty_active_selection_blocks_paint_and_inactive_paint_matches_no_mask() {
    let mut blocked = Session::new(Document::new(2, 2).unwrap());
    let id = only_id(blocked.document());
    let revision = blocked.revision();
    let pixels = png_bytes(blocked.document()).unwrap();
    blocked.execute(select_rect(20, 20, 1, 1)).unwrap();
    assert!(active_samples(&blocked).iter().all(|sample| *sample == 0));
    blocked
        .execute(paint(id, StrokeTool::Brush, vec![[0.5, 0.5]]))
        .unwrap();
    assert_eq!(blocked.revision(), revision);
    assert_eq!(png_bytes(blocked.document()).unwrap(), pixels);

    let source = Document::new(3, 1).unwrap();
    let id = only_id(&source);
    let command = paint(id, StrokeTool::Brush, vec![[0.5, 0.5], [2.5, 0.5]]);
    let mut open = Session::new(source.clone());
    open.execute(command.clone()).unwrap();
    let Command::PaintStroke {
        tool,
        color,
        size,
        opacity,
        points,
        ..
    } = command
    else {
        panic!("paint");
    };
    let direct = paint_stroke(
        &source,
        &Stroke {
            layer: id,
            tool,
            color: color.unwrap(),
            diameter: size,
            opacity,
            points,
        },
        None,
    )
    .unwrap()
    .unwrap();
    assert_eq!(colors(open.document()), colors(&direct));
    assert!(matches!(open.selection(), Selection::Inactive));
}

#[test]
fn resize_and_rotate_90_clear_the_selection_and_undo_restores_both() {
    let mut session = Session::new(Document::new(3, 2).unwrap());
    session.execute(select_rect(0, 0, 2, 1)).unwrap();
    let selected = session.selection().clone();

    session
        .execute(Command::Resize {
            width: 4,
            height: 2,
        })
        .unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        (session.document().width(), session.document().height()),
        (4, 2)
    );
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.selection(), &selected);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (3, 2)
    );

    session.execute(Command::Rotate { degrees: 90.0 }).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        (session.document().width(), session.document().height()),
        (2, 3)
    );
    session.execute(Command::Undo).unwrap();
    assert_eq!(session.selection(), &selected);
    assert_eq!(
        (session.document().width(), session.document().height()),
        (3, 2)
    );
}

#[test]
fn rotate_180_blur_and_same_size_edits_keep_the_selection() {
    let mut session = Session::new(Document::new(3, 2).unwrap());
    session.execute(select_rect(1, 0, 1, 2)).unwrap();
    let selected = session.selection().clone();

    session.execute(Command::Rotate { degrees: 180.0 }).unwrap();
    assert_eq!(session.selection(), &selected);
    session
        .execute(Command::GaussianBlur { radius: 1.0 })
        .unwrap();
    assert_eq!(session.selection(), &selected);
    session
        .execute(Command::Resize {
            width: 3,
            height: 2,
        })
        .unwrap();
    assert_eq!(session.selection(), &selected);
    session.execute(Command::AddLayer).unwrap();
    assert_eq!(session.selection(), &selected);
}

#[test]
fn replace_document_clears_the_selection_and_undo() {
    let mut session = Session::new(Document::new(2, 2).unwrap());
    session.execute(select_rect(0, 0, 1, 1)).unwrap();
    session.replace_document(Document::new(1, 1).unwrap());
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(session.document().width(), 1);
}

#[test]
fn a_bad_polygon_leaves_history_empty() {
    let mut session = Session::new(Document::new(2, 2).unwrap());
    let revision = session.revision();
    let pixels = png_bytes(session.document()).unwrap();
    assert_eq!(
        session
            .execute(Command::SelectPolygon {
                points: vec![[0.0, 0.0], [1.0, 1.0]],
                mode: SelectionMode::Replace,
            })
            .unwrap_err(),
        EngineError::Selection(SelectionError::Empty)
    );
    assert_eq!(
        session
            .execute(Command::SelectPolygon {
                points: vec![[0.0, 0.0], [1.0, 0.0], [f32::NAN, 1.0]],
                mode: SelectionMode::Add,
            })
            .unwrap_err(),
        EngineError::Selection(SelectionError::Invalid)
    );
    assert_eq!(
        session
            .execute(Command::SelectPolygon {
                points: vec![[0.0, 0.0]; 100_001],
                mode: SelectionMode::Intersect,
            })
            .unwrap_err(),
        EngineError::Selection(SelectionError::Excessive)
    );
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(session.revision(), revision);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );

    session.execute(select_rect(0, 0, 1, 1)).unwrap();
    let selected = session.selection().clone();
    assert!(
        session
            .execute(Command::SelectPolygon {
                points: vec![[0.0, 0.0]],
                mode: SelectionMode::Replace,
            })
            .is_err()
    );
    assert_eq!(session.selection(), &selected);
    assert_eq!(session.revision(), revision);
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn an_excessive_polygon_leaves_the_session_unchanged() {
    let mut session = Session::new(Document::new(4, 4096).unwrap());
    let revision = session.revision();
    let pixels = png_bytes(session.document()).unwrap();
    session.execute(select_rect(0, 0, 2, 2)).unwrap();
    let selected = session.selection().clone();
    let mut points = Vec::with_capacity(80_000);
    for index in 0..80_000 {
        let x = if index % 2 == 0 { 0.0 } else { 4.0 };
        points.push([x, (index % 4096) as f32]);
    }
    assert_eq!(
        session
            .execute(Command::SelectPolygon {
                points,
                mode: SelectionMode::Add,
            })
            .unwrap_err(),
        EngineError::Selection(SelectionError::Excessive)
    );
    assert_eq!(session.selection(), &selected);
    assert_eq!(session.revision(), revision);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn a_repeated_selection_does_not_become_an_undo_step() {
    let mut session = Session::new(Document::new(2, 2).unwrap());
    let revision = session.revision();
    let command = select_rect(0, 0, 2, 2);
    session.execute(command.clone()).unwrap();
    session.execute(command).unwrap();
    session.execute(Command::SelectAll).unwrap();
    session.execute(Command::Deselect).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    session.execute(Command::Undo).unwrap();
    assert_eq!(
        active_samples(&session),
        vec![255; 4],
        "deselect is the only new step after the repeated selects"
    );
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(session.revision(), revision);

    session.execute(Command::InvertSelection).unwrap();
    session.execute(Command::Deselect).unwrap();
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn history_budget_zero_drops_a_previous_active_mask() {
    let mut session = Session::with_history_budget(Document::new(2, 2).unwrap(), 0);
    let revision = session.revision();
    session.execute(select_rect(0, 0, 1, 1)).unwrap();
    assert_eq!(session.revision(), revision);
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
    session.execute(Command::Redo).unwrap();
    assert!(matches!(session.selection(), Selection::Active(_)));

    session.execute(select_rect(1, 0, 1, 1)).unwrap();
    assert_eq!(session.revision(), revision);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
    assert_eq!(active_samples(&session)[1], 255);
}

#[test]
fn a_shared_selection_mask_counts_once_toward_the_history_budget() {
    let mut session = Session::with_history_budget(Document::new(1, 1).unwrap(), 4);
    let id = only_id(session.document());
    session.execute(select_rect(0, 0, 1, 1)).unwrap();
    session
        .execute(paint(id, StrokeTool::Brush, vec![[0.5, 0.5]]))
        .unwrap();
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Active(_)));
    assert_eq!(
        session.document().pixel(id, 0, 0).unwrap(),
        Some(Rgba::TRANSPARENT)
    );
    session.execute(Command::Undo).unwrap();
    assert!(matches!(session.selection(), Selection::Inactive));
}

#[test]
fn selection_commands_round_trip_and_reject_unknown_fields() {
    let rectangle = Command::SelectRectangle {
        x: -1,
        y: 2,
        width: 3,
        height: 4,
        mode: SelectionMode::Subtract,
    };
    let polygon = Command::SelectPolygon {
        points: vec![[0.0, 0.0], [1.5, 0.0], [0.5, 2.0]],
        mode: SelectionMode::Intersect,
    };
    for command in [
        rectangle,
        polygon,
        Command::SelectAll,
        Command::Deselect,
        Command::InvertSelection,
    ] {
        let json = serde_json::to_string(&command).unwrap();
        assert_eq!(command_from_json(&json).unwrap(), command, "{json}");
    }
    for json in [
        r#"{"type":"select_rectangle","x":0,"y":0,"width":1,"height":1}"#,
        r#"{"type":"select_rectangle","x":0,"y":0,"width":1,"height":1,"mode":"xor"}"#,
        r#"{"type":"select_rectangle","x":0,"y":0,"width":1,"height":1,"mode":"replace","feather":1}"#,
        r#"{"type":"select_all","mode":"replace"}"#,
        r#"{"type":"deselect","x":0}"#,
        r#"{"type":"invert_selection","mode":"replace"}"#,
    ] {
        assert!(
            matches!(command_from_json(json), Err(EngineError::InvalidCommand(_))),
            "{json}"
        );
    }
}

#[test]
fn insert_raster_layer_undo_restores_pixels_and_redo_restores_the_import() {
    let mut document = Document::new(2, 1).unwrap();
    let bottom = only_id(&document);
    let kept = rgba(1, 2, 3, 255);
    document.set_pixel(bottom, 0, 0, kept).unwrap();
    let mut session = Session::new(document);
    let before = layer_ids(session.document());
    let source = vec![[9, 8, 7, 0], [4, 5, 6, 255]];
    session
        .execute(Command::InsertRasterLayer {
            above: bottom,
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            pixels: source,
            name: "Imported".into(),
            opacity: 1.0,
        })
        .unwrap();
    let imported = other_id(session.document(), bottom);
    let source = session.document().pixel(imported, 0, 0).unwrap();
    let right = session.document().pixel(imported, 1, 0).unwrap();
    assert_eq!(source, Some(rgba(9, 8, 7, 0)));
    assert_eq!(right, Some(rgba(4, 5, 6, 255)));

    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), before);
    assert_eq!(session.document().pixel(bottom, 0, 0).unwrap(), Some(kept));

    session.execute(Command::Redo).unwrap();
    let imported = other_id(session.document(), bottom);
    assert_eq!(session.document().pixel(imported, 0, 0).unwrap(), source);
    assert_eq!(session.document().pixel(imported, 1, 0).unwrap(), right);
    assert_eq!(session.document().pixel(bottom, 0, 0).unwrap(), Some(kept));
}

#[test]
fn a_failed_insert_raster_layer_leaves_the_session() {
    let mut session = Session::new(Document::new(2, 1).unwrap());
    let bottom = only_id(session.document());
    let revision = session.revision();
    let selection = session.selection().clone();
    let pixels = png_bytes(session.document()).unwrap();
    let missing = Command::InsertRasterLayer {
        above: LayerId::from_raw(90),
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        pixels: vec![[1, 2, 3, 4]],
        name: "Stamp".into(),
        opacity: 1.0,
    };
    let outside = Command::InsertRasterLayer {
        above: bottom,
        x: 8,
        y: 0,
        width: 1,
        height: 1,
        pixels: vec![[1, 2, 3, 4]],
        name: "Stamp".into(),
        opacity: 1.0,
    };
    let count = Command::InsertRasterLayer {
        above: bottom,
        x: 0,
        y: 0,
        width: 2,
        height: 1,
        pixels: vec![[1, 2, 3, 4]],
        name: "Stamp".into(),
        opacity: 1.0,
    };
    assert_eq!(
        session.execute(missing).unwrap_err(),
        EngineError::Document(DocumentError::MissingLayer)
    );
    assert_eq!(
        session.execute(outside).unwrap_err(),
        EngineError::Document(DocumentError::RasterOutsideCanvas)
    );
    assert_eq!(
        session.execute(count).unwrap_err(),
        EngineError::Document(DocumentError::InvalidRaster)
    );
    assert_eq!(session.revision(), revision);
    assert_eq!(session.selection(), &selection);
    assert_eq!(png_bytes(session.document()).unwrap(), pixels);
    assert_eq!(
        session.execute(Command::Undo).unwrap_err(),
        EngineError::EmptyHistory
    );
}

#[test]
fn insert_raster_layer_ignores_an_active_selection() {
    let mut session = Session::new(Document::new(2, 1).unwrap());
    let bottom = only_id(session.document());
    session.execute(select_rect(0, 0, 1, 1)).unwrap();
    let selection = session.selection().clone();
    session
        .execute(Command::InsertRasterLayer {
            above: bottom,
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            pixels: vec![[1, 2, 3, 255], [4, 5, 6, 0]],
            name: "In".into(),
            opacity: 1.0,
        })
        .unwrap();
    let imported = other_id(session.document(), bottom);
    assert_eq!(
        session.document().pixel(imported, 0, 0).unwrap(),
        Some(rgba(1, 2, 3, 255))
    );
    assert_eq!(
        session.document().pixel(imported, 1, 0).unwrap(),
        Some(rgba(4, 5, 6, 0))
    );
    assert_eq!(session.selection(), &selection);
}

#[test]
fn undo_of_insert_raster_layer_does_not_reuse_that_layer_id() {
    let mut session = Session::new(Document::new(1, 1).unwrap());
    let original = only_id(session.document());
    session
        .execute(Command::InsertRasterLayer {
            above: original,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            pixels: vec![[9, 8, 7, 255]],
            name: "Once".into(),
            opacity: 1.0,
        })
        .unwrap();
    let imported = other_id(session.document(), original);
    session.execute(Command::Undo).unwrap();
    session.execute(Command::AddLayer).unwrap();
    assert_ne!(other_id(session.document(), original), imported);
}

#[test]
fn command_from_json_round_trips_insert_raster_layer() {
    let command = Command::InsertRasterLayer {
        above: LayerId::from_raw(3),
        x: -2,
        y: 4,
        width: 1,
        height: 1,
        pixels: vec![[1, 2, 3, 0]],
        name: "Dot".into(),
        opacity: 1.0,
    };
    let json = serde_json::to_string(&command).unwrap();
    assert_eq!(command_from_json(&json).unwrap(), command);
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["type"], "insert_raster_layer");
    assert!(value["above"].is_number());
    assert_eq!(value["pixels"], serde_json::json!([[1, 2, 3, 0]]));
    assert!(!json.contains("opacity"));
    assert!(matches!(
        command_from_json(
            r#"{"type":"insert_raster_layer","above":3,"x":0,"y":0,"width":1,"height":1,"pixels":[[0,0,0,255]],"name":"Dot","extra":true}"#
        ),
        Err(EngineError::InvalidCommand(_))
    ));
    let faded = Command::InsertRasterLayer {
        above: LayerId::from_raw(3),
        x: 0,
        y: 0,
        width: 1,
        height: 1,
        pixels: vec![[1, 2, 3, 255]],
        name: "Dot".into(),
        opacity: 0.4,
    };
    let faded_json = serde_json::to_string(&faded).unwrap();
    assert_eq!(command_from_json(&faded_json).unwrap(), faded);
    assert!(faded_json.contains("opacity"));
}

#[test]
fn insert_raster_layer_opacity_is_one_undo() {
    let mut session = Session::new(Document::new(1, 1).unwrap());
    let bottom = only_id(session.document());
    session
        .execute(Command::InsertRasterLayer {
            above: bottom,
            x: 0,
            y: 0,
            width: 1,
            height: 1,
            pixels: vec![[9, 8, 7, 255]],
            name: "Faded".into(),
            opacity: 0.4,
        })
        .unwrap();
    let imported = other_id(session.document(), bottom);
    assert_eq!(session.document().opacity(imported).unwrap().value(), 0.4);
    assert_eq!(session.document().layer_ids().count(), 2);
    session.execute(Command::Undo).unwrap();
    assert_eq!(layer_ids(session.document()), vec![bottom]);
    session.execute(Command::Redo).unwrap();
    let imported = other_id(session.document(), bottom);
    assert_eq!(session.document().opacity(imported).unwrap().value(), 0.4);
    assert_eq!(
        session.document().pixel(imported, 0, 0).unwrap(),
        Some(rgba(9, 8, 7, 255))
    );
}
