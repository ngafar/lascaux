use lascaux_core::{
    Document, DocumentError, LayerId, Opacity, Rgba, gaussian_blur, resize, rotate_clockwise,
};

fn px(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba { r, g, b, a }
}

fn paint(doc: &mut Document, id: LayerId, rows: &[&[Rgba]]) {
    for (y, row) in rows.iter().enumerate() {
        for (x, pixel) in row.iter().enumerate() {
            doc.set_pixel(id, x as u32, y as u32, *pixel).unwrap();
        }
    }
}

fn assert_rows(doc: &Document, id: LayerId, rows: &[&[Rgba]]) {
    assert_eq!(doc.height() as usize, rows.len());
    for (y, row) in rows.iter().enumerate() {
        assert_eq!(doc.width() as usize, row.len(), "row {y}");
        for (x, pixel) in row.iter().enumerate() {
            assert_eq!(
                doc.pixel(id, x as u32, y as u32).unwrap(),
                Some(*pixel),
                "pixel {x},{y}"
            );
        }
    }
}

fn assert_metadata(doc: &Document, layers: &[(LayerId, &str, f32)]) {
    let ids: Vec<_> = layers.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(doc.layer_ids().collect::<Vec<_>>(), ids);
    for (id, name, opacity) in layers {
        assert_eq!(doc.layer_name(*id).unwrap(), *name);
        assert!(doc.is_visible(*id).unwrap());
        assert_eq!(doc.opacity(*id).unwrap().value(), *opacity);
    }
}

fn two_layer(
    width: u32,
    height: u32,
    first_rows: &[&[Rgba]],
    second_rows: &[&[Rgba]],
) -> (Document, LayerId, LayerId) {
    let mut doc = Document::new(width, height).unwrap();
    let first = doc.layer_ids().next().unwrap();
    paint(&mut doc, first, first_rows);
    let second = doc.add_layer();
    doc.set_opacity(second, Opacity::new(0.25).unwrap())
        .unwrap();
    paint(&mut doc, second, second_rows);
    (doc, first, second)
}

#[test]
fn resize_resamples_each_layer_with_nearest_neighbor() {
    let a = px(1, 2, 3, 4);
    let b = px(5, 6, 7, 8);
    let c = px(9, 10, 11, 12);
    let d = px(13, 14, 15, 16);
    let e = px(17, 18, 19, 20);
    let f = px(21, 22, 23, 24);
    let g = px(30, 31, 32, 33);
    let h = px(40, 41, 42, 43);
    let clear = Rgba::TRANSPARENT;

    let source_first: [&[Rgba]; 3] = [&[a, b], &[c, d], &[e, f]];
    let source_second: [&[Rgba]; 3] = [&[g, clear], &[clear, clear], &[clear, h]];
    let (doc, first, second) = two_layer(2, 3, &source_first, &source_second);

    let mut wide = resize(&doc, 4, 3).unwrap();
    assert_rows(&wide, first, &[&[a, a, b, b], &[c, c, d, d], &[e, e, f, f]]);
    assert_rows(
        &wide,
        second,
        &[
            &[g, g, clear, clear],
            &[clear, clear, clear, clear],
            &[clear, clear, h, h],
        ],
    );
    assert_metadata(&wide, &[(first, "Layer 1", 1.0), (second, "Layer 2", 0.25)]);
    assert_eq!(wide.pixel(first, 4, 0).unwrap(), None);
    assert_eq!(wide.pixel(first, 0, 3).unwrap(), None);

    let thin = resize(&doc, 1, 2).unwrap();
    assert_rows(&thin, first, &[&[a], &[c]]);
    assert_rows(&thin, second, &[&[g], &[clear]]);
    assert_metadata(&thin, &[(first, "Layer 1", 1.0), (second, "Layer 2", 0.25)]);

    let same = resize(&doc, 2, 3).unwrap();
    assert_rows(&same, first, &source_first);
    assert_rows(&same, second, &source_second);

    wide.set_pixel(first, 0, 0, px(9, 9, 9, 9)).unwrap();
    assert_rows(&doc, first, &source_first);
    assert_rows(&doc, second, &source_second);
    assert_eq!(doc.width(), 2);
    assert_eq!(doc.height(), 3);

    let third = wide.add_layer();
    assert_eq!(
        wide.layer_ids().collect::<Vec<_>>(),
        vec![first, second, third]
    );
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_eq!(wide.layer_name(third).unwrap(), "Layer 3");
    assert_eq!(wide.width(), 4);
    assert_eq!(wide.height(), 3);
    assert_eq!(wide.pixel(third, 3, 2).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(wide.pixel(third, 4, 0).unwrap(), None);
    assert_rows(&doc, first, &source_first);
}

#[test]
fn resize_rejects_empty_and_oversized_canvases() {
    let written = px(4, 5, 6, 7);
    let mut doc = Document::new(2, 2).unwrap();
    let id = doc.layer_ids().next().unwrap();
    doc.set_pixel(id, 1, 1, written).unwrap();
    doc.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();
    let second = doc.add_layer();

    let cases = [
        (0, 0, DocumentError::ZeroDimension),
        (0, 4, DocumentError::ZeroDimension),
        (4, 0, DocumentError::ZeroDimension),
        (0, u32::MAX, DocumentError::ZeroDimension),
        (u32::MAX, 0, DocumentError::ZeroDimension),
        (8000, 8001, DocumentError::TooManyPixels),
        (64_000_001, 1, DocumentError::TooManyPixels),
        (65537, 65537, DocumentError::TooManyPixels),
        (u32::MAX, u32::MAX, DocumentError::TooManyPixels),
    ];
    for (width, height, error) in cases {
        assert_eq!(
            resize(&doc, width, height).unwrap_err(),
            error,
            "{width}x{height}"
        );
        assert_eq!(doc.pixel(id, 1, 1).unwrap(), Some(written));
        assert_eq!(doc.pixel(second, 1, 1).unwrap(), Some(Rgba::TRANSPARENT));
        assert_eq!(doc.opacity(id).unwrap().value(), 0.5);
        assert_eq!(doc.width(), 2);
        assert_eq!(doc.height(), 2);
        assert_eq!(doc.layer_ids().collect::<Vec<_>>(), vec![id, second]);
    }
}

#[test]
fn rotate_clockwise_moves_each_pixel() {
    let a = px(1, 2, 3, 4);
    let b = px(5, 6, 7, 8);
    let c = px(9, 10, 11, 12);
    let d = px(13, 14, 15, 16);
    let e = px(17, 18, 19, 20);
    let f = px(21, 22, 23, 24);
    let g = px(30, 31, 32, 33);
    let h = px(40, 41, 42, 43);
    let clear = Rgba::TRANSPARENT;

    let source_first: [&[Rgba]; 3] = [&[a, b], &[c, d], &[e, f]];
    let source_second: [&[Rgba]; 3] = [&[g, clear], &[clear, clear], &[clear, h]];
    let (doc, first, second) = two_layer(2, 3, &source_first, &source_second);
    let layers = [(first, "Layer 1", 1.0), (second, "Layer 2", 0.25)];

    let mut quarter = rotate_clockwise(&doc, 1);
    assert_rows(&quarter, first, &[&[e, c, a], &[f, d, b]]);
    assert_rows(&quarter, second, &[&[clear, clear, g], &[h, clear, clear]]);
    assert_metadata(&quarter, &layers);
    assert_eq!(quarter.pixel(first, 0, 2).unwrap(), None);

    let half = rotate_clockwise(&doc, 2);
    assert_rows(&half, first, &[&[f, e], &[d, c], &[b, a]]);
    assert_rows(&half, second, &[&[h, clear], &[clear, clear], &[clear, g]]);
    assert_metadata(&half, &layers);

    let three = rotate_clockwise(&doc, 3);
    assert_rows(&three, first, &[&[b, d, f], &[a, c, e]]);
    assert_rows(&three, second, &[&[clear, clear, h], &[g, clear, clear]]);
    assert_metadata(&three, &layers);

    for turns in [0, 4] {
        let mut full = rotate_clockwise(&doc, turns);
        assert_rows(&full, first, &source_first);
        assert_rows(&full, second, &source_second);
        assert_metadata(&full, &layers);
        full.set_pixel(first, 0, 0, px(8, 8, 8, 8)).unwrap();
        assert_rows(&doc, first, &source_first);
    }

    let five = rotate_clockwise(&doc, 5);
    assert_rows(&five, first, &[&[e, c, a], &[f, d, b]]);
    assert_rows(&five, second, &[&[clear, clear, g], &[h, clear, clear]]);

    let wrapped = rotate_clockwise(&doc, u32::MAX);
    assert_rows(&wrapped, first, &[&[b, d, f], &[a, c, e]]);
    assert_rows(&wrapped, second, &[&[clear, clear, h], &[g, clear, clear]]);
    assert_metadata(&wrapped, &layers);

    quarter.set_pixel(first, 0, 0, px(7, 7, 7, 7)).unwrap();
    assert_rows(&doc, first, &source_first);
    assert_rows(&doc, second, &source_second);

    let third = quarter.add_layer();
    assert_eq!(quarter.width(), 3);
    assert_eq!(quarter.height(), 2);
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_eq!(
        quarter.layer_ids().collect::<Vec<_>>(),
        vec![first, second, third]
    );
    assert_eq!(quarter.pixel(third, 2, 1).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(quarter.pixel(third, 0, 2).unwrap(), None);
    assert_rows(&doc, first, &source_first);
}

#[test]
fn gaussian_blur_radius_zero_keeps_each_pixel() {
    let a = px(1, 2, 3, 4);
    let b = px(5, 6, 7, 8);
    let c = px(9, 10, 11, 12);
    let d = px(13, 14, 15, 16);
    let first_rows: [&[Rgba]; 2] = [&[a, b], &[c, d]];
    let second_rows: [&[Rgba]; 2] = [&[d, c], &[b, a]];
    let (doc, first, second) = two_layer(2, 2, &first_rows, &second_rows);
    let layers = [(first, "Layer 1", 1.0), (second, "Layer 2", 0.25)];

    for radius in [0.0, -0.0] {
        let mut blurred = gaussian_blur(&doc, radius).unwrap();
        assert_rows(&blurred, first, &first_rows);
        assert_rows(&blurred, second, &second_rows);
        assert_metadata(&blurred, &layers);
        blurred.set_pixel(first, 0, 0, px(1, 1, 1, 1)).unwrap();
        assert_rows(&doc, first, &first_rows);
        assert_rows(&doc, second, &second_rows);
    }
}

#[test]
fn gaussian_blur_keeps_uniform_partial_color_and_clears_hidden_rgb() {
    let fill = px(255, 128, 1, 0);
    let cleared = Rgba::TRANSPARENT;
    let other = px(7, 8, 9, 10);
    let mut doc = Document::new(3, 3).unwrap();
    let first = doc.layer_ids().next().unwrap();
    for y in 0..3 {
        for x in 0..3 {
            doc.set_pixel(first, x, y, fill).unwrap();
        }
    }
    let second = doc.add_layer();
    doc.set_opacity(second, Opacity::new(0.25).unwrap())
        .unwrap();
    for y in 0..3 {
        for x in 0..3 {
            doc.set_pixel(second, x, y, other).unwrap();
        }
    }

    let mut blurred = gaussian_blur(&doc, 4.0).unwrap();
    assert_eq!(blurred.width(), 3);
    assert_eq!(blurred.height(), 3);
    for y in 0..3 {
        for x in 0..3 {
            assert_eq!(blurred.pixel(first, x, y).unwrap(), Some(cleared));
            assert_eq!(blurred.pixel(second, x, y).unwrap(), Some(other));
            assert_eq!(doc.pixel(first, x, y).unwrap(), Some(fill));
        }
    }
    assert_metadata(
        &blurred,
        &[(first, "Layer 1", 1.0), (second, "Layer 2", 0.25)],
    );

    let mut tiny = Document::new(1, 1).unwrap();
    let only = tiny.layer_ids().next().unwrap();
    let dot = px(3, 4, 5, 6);
    tiny.set_pixel(only, 0, 0, dot).unwrap();
    let blurred_dot = gaussian_blur(&tiny, 7.0).unwrap();
    assert_eq!(blurred_dot.pixel(only, 0, 0).unwrap(), Some(dot));
    assert_eq!(tiny.pixel(only, 0, 0).unwrap(), Some(dot));

    let third = blurred.add_layer();
    assert_ne!(third, first);
    assert_ne!(third, second);
    assert_eq!(blurred.pixel(third, 2, 2).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(second, 1, 1).unwrap(), Some(other));
}

#[test]
fn gaussian_blur_of_one_bright_pixel_is_symmetric() {
    let mut doc = Document::new(5, 5).unwrap();
    let first = doc.layer_ids().next().unwrap();
    let second = doc.add_layer();
    doc.set_opacity(first, Opacity::new(0.5).unwrap()).unwrap();
    doc.set_opacity(second, Opacity::new(0.25).unwrap())
        .unwrap();
    doc.set_pixel(first, 2, 2, px(255, 0, 0, 255)).unwrap();
    doc.set_pixel(second, 2, 2, px(0, 180, 0, 200)).unwrap();

    let blurred = gaussian_blur(&doc, 2.0).unwrap();
    assert_centered_blur(&blurred, first);
    assert_centered_blur(&blurred, second);
    assert_metadata(
        &blurred,
        &[(first, "Layer 1", 0.5), (second, "Layer 2", 0.25)],
    );
    assert_eq!(doc.pixel(first, 2, 2).unwrap(), Some(px(255, 0, 0, 255)));
    assert_eq!(doc.pixel(first, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(doc.pixel(second, 2, 2).unwrap(), Some(px(0, 180, 0, 200)));
    assert_eq!(blurred.width(), 5);
    assert_eq!(blurred.height(), 5);
}

fn assert_centered_blur(doc: &Document, id: LayerId) {
    let center = doc.pixel(id, 2, 2).unwrap().unwrap();
    let mut spread = false;
    let mut falloff = false;
    for y in 0..5 {
        for x in 0..5 {
            let pixel = doc.pixel(id, x, y).unwrap().unwrap();
            assert_eq!(
                pixel,
                doc.pixel(id, 4 - x, y).unwrap().unwrap(),
                "x {x},{y}"
            );
            assert_eq!(
                pixel,
                doc.pixel(id, x, 4 - y).unwrap().unwrap(),
                "y {x},{y}"
            );
            assert!(pixel.r <= center.r);
            assert!(pixel.g <= center.g);
            assert!(pixel.b <= center.b);
            assert!(pixel.a <= center.a);
            if (x, y) != (2, 2) {
                if pixel != Rgba::TRANSPARENT {
                    spread = true;
                }
                if pixel.r < center.r
                    || pixel.g < center.g
                    || pixel.b < center.b
                    || pixel.a < center.a
                {
                    falloff = true;
                }
            }
        }
    }
    assert!(spread);
    assert!(falloff);
}

#[test]
fn gaussian_blur_keeps_opaque_color_against_transparent_black() {
    let red = px(255, 0, 0, 255);
    let mut doc = Document::new(5, 5).unwrap();
    let id = doc.layer_ids().next().unwrap();
    doc.set_pixel(id, 2, 2, red).unwrap();

    let blurred = gaussian_blur(&doc, 2.0).unwrap();
    let mut fringe = false;
    for y in 0..5 {
        for x in 0..5 {
            let pixel = blurred.pixel(id, x, y).unwrap().unwrap();
            if pixel.a == 0 {
                assert_eq!(pixel, Rgba::TRANSPARENT, "pixel {x},{y}");
            } else {
                assert_eq!(pixel.r, red.r, "pixel {x},{y}");
                assert_eq!(pixel.g, 0, "pixel {x},{y}");
                assert_eq!(pixel.b, 0, "pixel {x},{y}");
                if pixel.a < 255 {
                    fringe = true;
                }
            }
        }
    }
    assert!(fringe);
    assert_eq!(doc.pixel(id, 2, 2).unwrap(), Some(red));
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));
    assert_eq!(blurred.opacity(id).unwrap().value(), 1.0);
    assert_eq!(blurred.layer_name(id).unwrap(), "Layer 1");
}

#[test]
fn gaussian_blur_ignores_color_stored_under_zero_alpha() {
    let red = px(255, 0, 0, 255);
    let hidden = px(0, 255, 0, 0);
    let mut doc = Document::new(5, 5).unwrap();
    let id = doc.layer_ids().next().unwrap();
    for y in 0..5 {
        for x in 0..5 {
            doc.set_pixel(id, x, y, hidden).unwrap();
        }
    }
    doc.set_pixel(id, 2, 2, red).unwrap();

    let blurred = gaussian_blur(&doc, 2.0).unwrap();
    for y in 0..5 {
        for x in 0..5 {
            let pixel = blurred.pixel(id, x, y).unwrap().unwrap();
            assert_eq!(pixel.g, 0, "pixel {x},{y}");
            assert_eq!(pixel.b, 0, "pixel {x},{y}");
            if pixel.a == 0 {
                assert_eq!(pixel, Rgba::TRANSPARENT, "pixel {x},{y}");
            } else {
                assert_eq!(pixel.r, red.r, "pixel {x},{y}");
            }
        }
    }
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(hidden));
    assert_eq!(doc.pixel(id, 2, 2).unwrap(), Some(red));
}

#[test]
fn gaussian_blur_rejects_a_bad_radius() {
    let written = px(9, 8, 7, 6);
    let mut doc = Document::new(2, 2).unwrap();
    let id = doc.layer_ids().next().unwrap();
    doc.set_pixel(id, 0, 1, written).unwrap();
    doc.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();

    let radii = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.01,
        -1.0,
        -42.0,
        f32::MIN,
    ];
    for radius in radii {
        let error = gaussian_blur(&doc, radius).unwrap_err();
        let copied = error;
        assert_eq!(copied, DocumentError::InvalidRadius);
        assert_eq!(error, DocumentError::InvalidRadius);
        assert_eq!(doc.pixel(id, 0, 1).unwrap(), Some(written));
        assert_eq!(doc.opacity(id).unwrap().value(), 0.5);
        assert_eq!(doc.width(), 2);
        assert_eq!(doc.height(), 2);
    }
}

#[test]
fn gaussian_blur_rejects_an_extreme_finite_radius_without_changing_pixels() {
    let written = px(9, 8, 7, 6);
    let mut doc = Document::new(2, 2).unwrap();
    let id = doc.layer_ids().next().unwrap();
    doc.set_pixel(id, 0, 1, written).unwrap();
    doc.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();

    for radius in [65_537.0, 1.0e20, f32::MAX] {
        let error = gaussian_blur(&doc, radius).unwrap_err();
        assert_eq!(error, DocumentError::ExcessiveBlur, "radius {radius}");
        assert_eq!(doc.pixel(id, 0, 1).unwrap(), Some(written));
        assert_eq!(doc.opacity(id).unwrap().value(), 0.5);
        assert_eq!(doc.width(), 2);
        assert_eq!(doc.height(), 2);
    }
}

#[test]
fn gaussian_blur_rejects_when_pixels_or_layers_make_the_work_too_large() {
    let mut small = Document::new(64, 64).unwrap();
    let small_id = small.layer_ids().next().unwrap();
    small
        .set_pixel(small_id, 32, 32, px(255, 0, 0, 255))
        .unwrap();
    let blurred = gaussian_blur(&small, 32.0).unwrap();
    assert_ne!(
        blurred.pixel(small_id, 32, 32).unwrap(),
        Some(px(255, 0, 0, 255))
    );
    assert_eq!(
        small.pixel(small_id, 32, 32).unwrap(),
        Some(px(255, 0, 0, 255))
    );
    assert_eq!(
        small.pixel(small_id, 31, 32).unwrap(),
        Some(Rgba::TRANSPARENT)
    );

    let wide = Document::new(2048, 2048).unwrap();
    let wide_id = wide.layer_ids().next().unwrap();
    assert_eq!(
        gaussian_blur(&wide, 32.0).unwrap_err(),
        DocumentError::ExcessiveBlur
    );
    assert_eq!(wide.pixel(wide_id, 0, 0).unwrap(), Some(Rgba::TRANSPARENT));

    let mut stacked = Document::new(64, 64).unwrap();
    let bottom = stacked.layer_ids().next().unwrap();
    stacked.set_pixel(bottom, 1, 1, px(4, 5, 6, 7)).unwrap();
    for _ in 0..511 {
        stacked.add_layer();
    }
    assert_eq!(stacked.layer_ids().count(), 512);
    assert_eq!(
        gaussian_blur(&stacked, 32.0).unwrap_err(),
        DocumentError::ExcessiveBlur
    );
    assert_eq!(stacked.pixel(bottom, 1, 1).unwrap(), Some(px(4, 5, 6, 7)));
}

#[test]
fn gaussian_blur_runs_the_largest_supported_radius_on_a_small_canvas() {
    let mut doc = Document::new(2, 2).unwrap();
    let id = doc.layer_ids().next().unwrap();
    doc.set_pixel(id, 0, 0, px(255, 0, 0, 255)).unwrap();
    let blurred = gaussian_blur(&doc, 65_536.0).unwrap();
    assert_eq!(blurred.width(), 2);
    assert_eq!(blurred.height(), 2);
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(px(255, 0, 0, 255)));
    assert!(blurred.pixel(id, 1, 1).unwrap().unwrap().r > 0);
}
