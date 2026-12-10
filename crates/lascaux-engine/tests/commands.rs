use lascaux_engine::{
    Command, Document, DocumentError, EngineError, Revision, Rgba, Session, command_from_json,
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
