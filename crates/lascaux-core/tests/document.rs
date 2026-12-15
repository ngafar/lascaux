use std::mem::size_of;

use lascaux_core::{Document, DocumentError, LayerId, Opacity, Rgba, retained_pixel_bytes};

fn rgba_buffer_bytes(width: u32, height: u32) -> u64 {
    u64::from(width) * u64::from(height) * size_of::<Rgba>() as u64
}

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

#[test]
fn opacity_change_on_a_clone_keeps_the_pixel_buffer() {
    let mut original = Document::new(2, 3).unwrap();
    let id = only_layer(&original);
    let written = Rgba {
        r: 1,
        g: 2,
        b: 3,
        a: 4,
    };
    original.set_pixel(id, 1, 2, written).unwrap();
    let mut clone = original.clone();

    clone.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();

    assert_eq!(retained_pixel_bytes(&original, &[&clone]), Some(0));
    assert_eq!(retained_pixel_bytes(&clone, &[&original]), Some(0));
    assert_eq!(original.pixel(id, 1, 2).unwrap(), Some(written));
    assert_eq!(original.pixel(id, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(original.opacity(id).unwrap().value(), 1.0);
    assert_eq!(clone.pixel(id, 1, 2).unwrap(), Some(written));
    assert_eq!(clone.opacity(id).unwrap().value(), 0.5);
}

#[test]
fn pixel_write_on_a_clone_retains_that_buffer() {
    let mut original = Document::new(2, 3).unwrap();
    let id = only_layer(&original);
    let before = Rgba {
        r: 1,
        g: 2,
        b: 3,
        a: 4,
    };
    original.set_pixel(id, 0, 0, before).unwrap();
    let mut clone = original.clone();
    let after = Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 6,
    };
    clone.set_pixel(id, 0, 0, after).unwrap();

    let bytes = rgba_buffer_bytes(original.width(), original.height());
    assert_eq!(retained_pixel_bytes(&original, &[&clone]), Some(bytes));
    assert_eq!(retained_pixel_bytes(&clone, &[&original]), Some(bytes));
    assert_eq!(original.pixel(id, 0, 0).unwrap(), Some(before));
    assert_eq!(clone.pixel(id, 0, 0).unwrap(), Some(after));
}

#[test]
fn pixel_write_on_one_layer_retains_only_that_layer() {
    let mut original = Document::new(2, 3).unwrap();
    let first = only_layer(&original);
    let second = original.add_layer();
    let kept = Rgba {
        r: 4,
        g: 5,
        b: 6,
        a: 7,
    };
    original.set_pixel(second, 1, 0, kept).unwrap();
    let mut clone = original.clone();
    let edited = Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 6,
    };
    clone.set_pixel(first, 0, 1, edited).unwrap();

    let one_layer = rgba_buffer_bytes(original.width(), original.height());
    assert_eq!(retained_pixel_bytes(&original, &[&clone]), Some(one_layer));
    assert_eq!(retained_pixel_bytes(&clone, &[&original]), Some(one_layer));
    assert_eq!(
        original.pixel(first, 0, 1).unwrap(),
        Some(Rgba::TRANSPARENT)
    );
    assert_eq!(clone.pixel(first, 0, 1).unwrap(), Some(edited));
    assert_eq!(original.pixel(second, 1, 0).unwrap(), Some(kept));
    assert_eq!(clone.pixel(second, 1, 0).unwrap(), Some(kept));
}

#[test]
fn separately_built_documents_count_every_retained_layer() {
    let current = Document::new(4, 2).unwrap();
    let mut retained = Document::new(4, 2).unwrap();
    retained.add_layer();

    let layer_bytes = rgba_buffer_bytes(4, 2);
    assert_eq!(
        retained_pixel_bytes(&current, &[&retained]),
        Some(layer_bytes * 2)
    );
    assert_eq!(
        retained_pixel_bytes(&retained, &[&current]),
        Some(layer_bytes)
    );
}

#[test]
fn cloned_buffers_count_once_when_retained_together() {
    let current = Document::new(2, 2).unwrap();
    let shared = Document::new(3, 1).unwrap();
    let clone = shared.clone();

    assert_eq!(
        retained_pixel_bytes(&current, &[&shared, &clone]),
        Some(rgba_buffer_bytes(3, 1))
    );
}

#[test]
fn current_document_in_retained_counts_no_bytes() {
    let mut doc = Document::new(3, 2).unwrap();
    doc.add_layer();
    assert_eq!(retained_pixel_bytes(&doc, &[&doc]), Some(0));
}

fn ids(doc: &Document) -> Vec<LayerId> {
    doc.layer_ids().collect()
}

fn red() -> Rgba {
    Rgba {
        r: 200,
        g: 10,
        b: 10,
        a: 255,
    }
}

fn blue() -> Rgba {
    Rgba {
        r: 10,
        g: 20,
        b: 200,
        a: 255,
    }
}

fn green() -> Rgba {
    Rgba {
        r: 10,
        g: 180,
        b: 40,
        a: 255,
    }
}

#[test]
fn delete_layer_removes_that_layer_and_keeps_the_rest() {
    let mut doc = Document::new(1, 1).unwrap();
    let bottom = only_layer(&doc);
    doc.set_pixel(bottom, 0, 0, red()).unwrap();
    let middle = doc.add_layer();
    doc.set_pixel(middle, 0, 0, green()).unwrap();
    let top = doc.add_layer();
    doc.set_pixel(top, 0, 0, blue()).unwrap();

    doc.delete_layer(middle).unwrap();
    assert_eq!(ids(&doc), vec![bottom, top]);
    assert_eq!(doc.pixel(bottom, 0, 0).unwrap(), Some(red()));
    assert_eq!(doc.pixel(top, 0, 0).unwrap(), Some(blue()));
    assert_eq!(
        doc.pixel(middle, 0, 0).unwrap_err(),
        DocumentError::MissingLayer
    );

    let missing = LayerId::from_raw(bottom.raw().wrapping_add(100));
    assert_eq!(
        doc.delete_layer(missing).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(ids(&doc), vec![bottom, top]);
    assert_eq!(doc.pixel(bottom, 0, 0).unwrap(), Some(red()));
    assert_eq!(doc.pixel(top, 0, 0).unwrap(), Some(blue()));
}

#[test]
fn delete_last_layer_keeps_the_document() {
    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    doc.set_pixel(id, 0, 0, red()).unwrap();
    doc.rename_layer(id, "Paint").unwrap();

    assert_eq!(doc.delete_layer(id).unwrap_err(), DocumentError::LastLayer);
    assert_eq!(ids(&doc), vec![id]);
    assert_eq!(doc.layer_name(id).unwrap(), "Paint");
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(red()));
}

#[test]
fn duplicate_layer_shares_pixels_until_one_side_is_written() {
    let mut doc = Document::new(2, 2).unwrap();
    let source = only_layer(&doc);
    doc.rename_layer(source, "Sky").unwrap();
    doc.set_visible(source, false).unwrap();
    doc.set_opacity(source, Opacity::new(0.25).unwrap())
        .unwrap();
    let written = Rgba {
        r: 4,
        g: 5,
        b: 6,
        a: 7,
    };
    doc.set_pixel(source, 1, 0, written).unwrap();
    let above = doc.add_layer();
    let before = doc.clone();

    let copy = doc.duplicate_layer(source).unwrap();
    assert_eq!(ids(&doc), vec![source, copy, above]);
    assert_ne!(copy, source);
    assert_eq!(doc.layer_name(copy).unwrap(), "Sky copy");
    assert!(!doc.is_visible(copy).unwrap());
    assert_eq!(doc.opacity(copy).unwrap().value(), 0.25);
    assert_eq!(doc.pixel(copy, 1, 0).unwrap(), Some(written));
    assert_eq!(retained_pixel_bytes(&before, &[&doc]), Some(0));

    let edited = Rgba {
        r: 9,
        g: 8,
        b: 7,
        a: 6,
    };
    doc.set_pixel(copy, 1, 0, edited).unwrap();
    assert_eq!(
        retained_pixel_bytes(&before, &[&doc]),
        Some(rgba_buffer_bytes(2, 2))
    );
    assert_eq!(before.pixel(source, 1, 0).unwrap(), Some(written));
    assert_eq!(doc.pixel(source, 1, 0).unwrap(), Some(written));
    assert_eq!(doc.pixel(copy, 1, 0).unwrap(), Some(edited));

    assert_eq!(
        doc.duplicate_layer(LayerId::from_raw(99)).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(ids(&doc), vec![source, copy, above]);
}

#[test]
fn rename_layer_rejects_an_empty_name_and_a_missing_id() {
    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    doc.rename_layer(id, " Sky ").unwrap();
    assert_eq!(doc.layer_name(id).unwrap(), " Sky ");

    assert_eq!(
        doc.rename_layer(id, "").unwrap_err(),
        DocumentError::EmptyName
    );
    assert_eq!(doc.layer_name(id).unwrap(), " Sky ");

    let missing = LayerId::from_raw(id.raw() + 3);
    assert_eq!(
        doc.rename_layer(missing, "Other").unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(doc.layer_name(id).unwrap(), " Sky ");
    assert_eq!(ids(&doc), vec![id]);
}

#[test]
fn move_layer_uses_the_index_after_the_move() {
    let mut doc = Document::new(1, 1).unwrap();
    let a = only_layer(&doc);
    let b = doc.add_layer();
    let c = doc.add_layer();
    assert_eq!(ids(&doc), vec![a, b, c]);

    doc.move_layer(c, 0).unwrap();
    assert_eq!(ids(&doc), vec![c, a, b]);

    let mut doc = Document::new(1, 1).unwrap();
    let a = only_layer(&doc);
    let b = doc.add_layer();
    let c = doc.add_layer();
    doc.move_layer(a, 2).unwrap();
    assert_eq!(ids(&doc), vec![b, c, a]);

    doc.move_layer(a, 2).unwrap();
    assert_eq!(ids(&doc), vec![b, c, a]);

    assert_eq!(doc.move_layer(a, 3).unwrap_err(), DocumentError::LayerIndex);
    assert_eq!(ids(&doc), vec![b, c, a]);
    assert_eq!(
        doc.move_layer(LayerId::from_raw(50), 0).unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_eq!(ids(&doc), vec![b, c, a]);
}

fn two_layers() -> (Document, LayerId, LayerId) {
    let mut doc = Document::new(3, 2).unwrap();
    let bottom = doc.layer_ids().next().unwrap();
    doc.set_pixel(bottom, 0, 0, red()).unwrap();
    doc.set_pixel(bottom, 2, 1, blue()).unwrap();
    let top = doc.add_layer();
    doc.set_pixel(top, 1, 0, green()).unwrap();
    (doc, bottom, top)
}

fn assert_same_pixels(before: &Document, after: &Document) {
    assert_eq!(after.width(), before.width());
    assert_eq!(after.height(), before.height());
    assert_eq!(after.next_layer_id(), before.next_layer_id());
    assert_eq!(ids(after), ids(before));
    for id in ids(before) {
        for y in 0..before.height() {
            for x in 0..before.width() {
                assert_eq!(
                    after.pixel(id, x, y).unwrap(),
                    before.pixel(id, x, y).unwrap()
                );
            }
        }
    }
}

#[test]
fn insert_raster_layer_places_one_layer_above_the_given_layer() {
    let (mut doc, bottom, top) = two_layers();
    let next = doc.next_layer_id();
    let ghost = Rgba {
        r: 9,
        g: 1,
        b: 2,
        a: 0,
    };
    let solid = Rgba {
        r: 3,
        g: 4,
        b: 5,
        a: 255,
    };
    let inserted = doc
        .insert_raster_layer(bottom, 1, 0, 2, 1, &[ghost, solid], "Stamp")
        .unwrap();

    assert_eq!(inserted.raw(), next);
    assert_eq!(ids(&doc), vec![bottom, inserted, top]);
    assert_eq!((doc.width(), doc.height()), (3, 2));
    assert_eq!(doc.layer_name(inserted).unwrap(), "Stamp");
    assert!(doc.is_visible(inserted).unwrap());
    assert_eq!(doc.opacity(inserted).unwrap().value(), 1.0);
    assert_eq!(doc.pixel(inserted, 1, 0).unwrap(), Some(ghost));
    assert_eq!(doc.pixel(inserted, 2, 0).unwrap(), Some(solid));
    assert_eq!(doc.pixel(inserted, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(inserted, 0, 1).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(bottom, 0, 0).unwrap(), Some(red()));
    assert_eq!(doc.pixel(bottom, 2, 1).unwrap(), Some(blue()));
    assert_eq!(doc.pixel(top, 1, 0).unwrap(), Some(green()));
    assert_eq!(doc.pixel(top, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
}

#[test]
fn insert_raster_layer_clips_a_negative_origin() {
    let (mut doc, bottom, _) = two_layers();
    let kept = Rgba {
        r: 9,
        g: 1,
        b: 2,
        a: 0,
    };
    let pixels = [
        Rgba {
            r: 1,
            g: 0,
            b: 0,
            a: 255,
        },
        Rgba {
            r: 2,
            g: 0,
            b: 0,
            a: 255,
        },
        Rgba {
            r: 3,
            g: 0,
            b: 0,
            a: 255,
        },
        kept,
    ];
    let inserted = doc
        .insert_raster_layer(bottom, -1, -1, 2, 2, &pixels, "Clip")
        .unwrap();
    assert_eq!(doc.pixel(inserted, 0, 0).unwrap(), Some(kept));
    assert_eq!(doc.pixel(inserted, 1, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(inserted, 0, 1).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(inserted, 1, 1).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!((doc.width(), doc.height()), (3, 2));
}

#[test]
fn insert_raster_layer_stores_only_the_overlap_of_a_larger_source() {
    let mut doc = Document::new(2, 2).unwrap();
    let bottom = only_layer(&doc);
    let mut pixels = Vec::new();
    for index in 0..9 {
        let sample = u8::try_from(index).unwrap();
        pixels.push(Rgba {
            r: sample,
            g: 0,
            b: 0,
            a: 255,
        });
    }
    let inserted = doc
        .insert_raster_layer(bottom, 0, 0, 3, 3, &pixels, "Big")
        .unwrap();
    assert_eq!((doc.width(), doc.height()), (2, 2));
    assert_eq!(
        doc.pixel(inserted, 0, 0).unwrap(),
        Some(Rgba {
            r: 0,
            g: 0,
            b: 0,
            a: 255,
        })
    );
    assert_eq!(
        doc.pixel(inserted, 1, 1).unwrap(),
        Some(Rgba {
            r: 4,
            g: 0,
            b: 0,
            a: 255,
        })
    );
    assert_eq!(doc.pixel(inserted, 2, 2).unwrap(), None);
}

#[test]
fn insert_raster_layer_rejects_a_bad_raster_without_changing_the_document() {
    let (doc, bottom, _) = two_layers();
    let pixel = [red()];

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(bottom, 0, 0, 1, 1, &pixel, "")
            .unwrap_err(),
        DocumentError::EmptyName
    );
    assert_same_pixels(&doc, &failed);

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(bottom, 8, 0, 1, 1, &pixel, "Stamp")
            .unwrap_err(),
        DocumentError::RasterOutsideCanvas
    );
    assert_same_pixels(&doc, &failed);

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(LayerId::from_raw(90), 0, 0, 1, 1, &pixel, "Stamp")
            .unwrap_err(),
        DocumentError::MissingLayer
    );
    assert_same_pixels(&doc, &failed);

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(bottom, 0, 0, 0, 1, &[], "Stamp")
            .unwrap_err(),
        DocumentError::InvalidRaster
    );
    assert_same_pixels(&doc, &failed);

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(bottom, 0, 0, 2, 1, &pixel, "Stamp")
            .unwrap_err(),
        DocumentError::InvalidRaster
    );
    assert_same_pixels(&doc, &failed);

    let mut failed = doc.clone();
    assert_eq!(
        failed
            .insert_raster_layer(bottom, 0, 0, 64_000_001, 1, &[], "Stamp")
            .unwrap_err(),
        DocumentError::TooManyPixels
    );
    assert_same_pixels(&doc, &failed);
}

#[test]
fn composite_with_insert_stacks_above_the_target_and_leaves_the_document() {
    let mut document = Document::new(1, 1).unwrap();
    let bottom = only_layer(&document);
    document
        .set_pixel(
            bottom,
            0,
            0,
            Rgba {
                r: 200,
                g: 0,
                b: 0,
                a: 255,
            },
        )
        .unwrap();
    let top = document.add_layer();
    document
        .set_pixel(
            top,
            0,
            0,
            Rgba {
                r: 0,
                g: 0,
                b: 200,
                a: 255,
            },
        )
        .unwrap();
    let before = document.composite_rgba8();
    let overlay = [[0, 180, 0, 255]];
    let between = document
        .composite_with_insert(bottom, &overlay, 1.0)
        .unwrap();
    assert_eq!(between, [0, 0, 200, 255]);
    let above = document.composite_with_insert(top, &overlay, 1.0).unwrap();
    assert_eq!(above, [0, 180, 0, 255]);
    let clear = document.composite_with_insert(top, &overlay, 0.0).unwrap();
    assert_eq!(clear, before);
    assert_eq!(document.composite_rgba8(), before);
    assert_eq!(
        document
            .composite_with_insert(bottom, &[[0, 0, 0, 255]], 1.5)
            .unwrap_err(),
        DocumentError::InvalidOpacity
    );
    assert_eq!(
        document
            .composite_with_insert(LayerId::from_raw(90), &overlay, 1.0)
            .unwrap_err(),
        DocumentError::MissingLayer
    );
}
