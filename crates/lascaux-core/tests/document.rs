use lascaux_core::{Document, DocumentError, LayerId, Opacity, Rgba};

fn only_layer(doc: &Document) -> LayerId {
    let mut ids = doc.layer_ids();
    let id = ids.next().expect("document has a layer");
    assert!(ids.next().is_none());
    id
}

#[test]
fn new_document_has_one_transparent_layer_and_keeps_ids() {
    let mut doc = Document::new(2, 3).expect("2x3 canvas");
    assert_eq!(doc.width(), 2);
    assert_eq!(doc.height(), 3);

    let id = only_layer(&doc);
    assert_eq!(doc.layer_name(id).unwrap(), "Layer 1");
    assert!(doc.is_visible(id).unwrap());
    doc.set_visible(id, false).unwrap();
    assert!(!doc.is_visible(id).unwrap());
    doc.set_visible(id, true).unwrap();
    assert!(doc.is_visible(id).unwrap());
    assert_eq!(doc.opacity(id).unwrap().value(), 1.0);

    for y in 0..3 {
        for x in 0..2 {
            assert_eq!(doc.pixel(id, x, y).unwrap(), Some(Rgba::TRANSPARENT));
        }
    }

    let written = Rgba {
        r: 10,
        g: 20,
        b: 30,
        a: 40,
    };
    doc.set_pixel(id, 1, 2, written).unwrap();
    assert_eq!(doc.pixel(id, 1, 2).unwrap(), Some(written));
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));

    let saved = doc.clone();
    let second = doc.add_layer();
    assert_eq!(doc.layer_ids().collect::<Vec<_>>(), vec![id, second]);
    assert_eq!(doc.layer_name(second).unwrap(), "Layer 2");
    assert!(doc.is_visible(second).unwrap());
    assert_eq!(doc.opacity(second).unwrap().value(), 1.0);
    assert_eq!(doc.pixel(id, 1, 2).unwrap(), Some(written));
    assert_eq!(doc.pixel(second, 1, 2).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(second, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));

    assert_eq!(saved.layer_ids().count(), 1);
    assert_eq!(saved.pixel(id, 1, 2).unwrap(), Some(written));

    let mut edited = saved.clone();
    let other = Rgba {
        r: 1,
        g: 2,
        b: 3,
        a: 4,
    };
    edited.set_pixel(id, 1, 2, other).unwrap();
    assert_eq!(saved.pixel(id, 1, 2).unwrap(), Some(written));
    assert_eq!(edited.pixel(id, 1, 2).unwrap(), Some(other));
}

#[test]
fn zero_dimension_does_not_return_a_document() {
    assert_eq!(
        Document::new(0, 4).unwrap_err(),
        DocumentError::ZeroDimension
    );
    assert_eq!(
        Document::new(4, 0).unwrap_err(),
        DocumentError::ZeroDimension
    );
    assert_eq!(
        Document::new(0, 0).unwrap_err(),
        DocumentError::ZeroDimension
    );
    assert_eq!(
        Document::new(0, u32::MAX).unwrap_err(),
        DocumentError::ZeroDimension
    );
}

#[test]
fn failed_write_leaves_the_existing_document_unchanged() {
    let mut doc = Document::new(2, 2).unwrap();
    let id = only_layer(&doc);
    let written = Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 6,
    };
    doc.set_pixel(id, 0, 0, written).unwrap();
    doc.set_opacity(id, Opacity::new(0.25).unwrap()).unwrap();

    assert_eq!(
        doc.set_pixel(id, 2, 0, Rgba::TRANSPARENT).unwrap_err(),
        DocumentError::OutsideCanvas
    );
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(written));
    assert_eq!(doc.opacity(id).unwrap().value(), 0.25);
    assert_eq!(doc.width(), 2);
    assert_eq!(doc.height(), 2);
    assert_eq!(doc.layer_ids().count(), 1);
}

#[test]
fn canvas_over_the_pixel_limit_is_rejected() {
    assert_eq!(
        Document::new(8000, 8001).unwrap_err(),
        DocumentError::TooManyPixels
    );
    assert_eq!(
        Document::new(64_000_001, 1).unwrap_err(),
        DocumentError::TooManyPixels
    );
    assert_eq!(
        Document::new(65537, 65537).unwrap_err(),
        DocumentError::TooManyPixels
    );
    assert_eq!(
        Document::new(u32::MAX, u32::MAX).unwrap_err(),
        DocumentError::TooManyPixels
    );
}

#[test]
fn canvas_at_the_pixel_limit_is_accepted() {
    let doc = Document::new(8000, 8000).expect("64_000_000 pixels is allowed");
    assert_eq!(doc.width(), 8000);
    assert_eq!(doc.height(), 8000);
    let id = only_layer(&doc);
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(id, 7999, 7999).unwrap(), Some(Rgba::TRANSPARENT));
}

#[test]
fn opacity_outside_the_unit_interval_is_rejected() {
    for value in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.01,
        1.01,
        -1.0,
        2.0,
    ] {
        assert_eq!(
            Opacity::new(value).unwrap_err(),
            DocumentError::InvalidOpacity
        );
    }

    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    assert_eq!(doc.opacity(id).unwrap().value(), 1.0);

    assert!(Opacity::new(f32::NAN).is_err());
    assert_eq!(doc.opacity(id).unwrap().value(), 1.0);

    doc.set_opacity(id, Opacity::new(0.0).unwrap()).unwrap();
    assert_eq!(doc.opacity(id).unwrap().value(), 0.0);
    doc.set_opacity(id, Opacity::new(1.0).unwrap()).unwrap();
    assert_eq!(doc.opacity(id).unwrap().value(), 1.0);
    doc.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();
    assert_eq!(doc.opacity(id).unwrap().value(), 0.5);
}

#[test]
fn missing_layer_is_an_error_and_leaves_pixels_in_place() {
    let mut donor = Document::new(1, 1).unwrap();
    let missing = donor.add_layer();
    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    let written = Rgba {
        r: 5,
        g: 6,
        b: 7,
        a: 8,
    };
    doc.set_pixel(id, 0, 0, written).unwrap();

    assert_eq!(
        doc.pixel(missing, 0, 0).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.set_pixel(missing, 0, 0, Rgba::TRANSPARENT).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.set_opacity(missing, Opacity::new(0.0).unwrap())
            .unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.layer_name(missing).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.opacity(missing).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.is_visible(missing).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(
        doc.set_visible(missing, false).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert!(doc.is_visible(id).unwrap());

    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(written));
    assert_eq!(doc.opacity(id).unwrap().value(), 1.0);
    assert_eq!(doc.layer_name(id).unwrap(), "Layer 1");
}

#[test]
fn coordinate_outside_the_canvas_is_not_a_pixel_on_read() {
    let mut doc = Document::new(2, 3).unwrap();
    let id = only_layer(&doc);
    let written = Rgba {
        r: 4,
        g: 3,
        b: 2,
        a: 1,
    };
    doc.set_pixel(id, 1, 1, written).unwrap();

    assert_eq!(doc.pixel(id, 2, 0).unwrap(), None);
    assert_eq!(doc.pixel(id, 0, 3).unwrap(), None);
    assert_eq!(doc.pixel(id, 2, 3).unwrap(), None);
    assert_eq!(doc.pixel(id, u32::MAX, 0).unwrap(), None);

    assert_eq!(
        doc.set_pixel(id, 2, 1, Rgba::TRANSPARENT).unwrap_err(),
        DocumentError::OutsideCanvas
    );
    assert_eq!(
        doc.set_pixel(id, 1, 3, Rgba::TRANSPARENT).unwrap_err(),
        DocumentError::OutsideCanvas
    );
    assert_eq!(doc.pixel(id, 1, 1).unwrap(), Some(written));
    assert_eq!(doc.pixel(id, 1, 2).unwrap(), Some(Rgba::TRANSPARENT));
}
