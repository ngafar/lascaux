use lascaux_core::{
    Document, Opacity, PngError, Rgba, document_from_png, png_bytes, png_preserves_layers,
    raster_from_png,
};

fn rgba(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba { r, g, b, a }
}

fn only_layer(doc: &Document) -> lascaux_core::LayerId {
    let mut ids = doc.layer_ids();
    let id = ids.next().expect("document has a layer");
    assert!(ids.next().is_none());
    id
}

fn assert_pixel(bytes: &[u8], pixel: Rgba) {
    let opened = document_from_png(bytes).unwrap();
    let id = only_layer(&opened);
    assert_eq!(opened.width(), 1);
    assert_eq!(opened.height(), 1);
    assert_eq!(opened.layer_name(id).unwrap(), "Layer 1");
    assert!(opened.is_visible(id).unwrap());
    assert_eq!(opened.opacity(id).unwrap().value(), 1.0);
    assert_eq!(opened.pixel(id, 0, 0).unwrap(), Some(pixel));
}

fn ihdr(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13];
    bytes.extend_from_slice(b"IHDR");
    bytes.extend_from_slice(&width.to_be_bytes());
    bytes.extend_from_slice(&height.to_be_bytes());
    bytes
}

#[test]
fn png_without_alpha_opens_as_opaque_rgba_and_keeps_existing_alpha() {
    // 1x1 grayscale sample 127.
    let gray = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 0,
        0, 0, 0, 58, 126, 155, 85, 0, 0, 0, 13, 73, 68, 65, 84, 120, 1, 1, 2, 0, 253, 255, 0, 127,
        0, 129, 0, 128, 124, 75, 108, 163, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    assert_pixel(&gray, rgba(127, 127, 127, 255));

    // 1x1 RGB red.
    let rgb = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 2,
        0, 0, 0, 144, 119, 83, 222, 0, 0, 0, 15, 73, 68, 65, 84, 120, 1, 1, 4, 0, 251, 255, 0, 255,
        0, 0, 3, 1, 1, 0, 141, 29, 229, 130, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    assert_pixel(&rgb, rgba(255, 0, 0, 255));

    // 1x1 palette entry blue.
    let palette = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 3,
        0, 0, 0, 40, 203, 52, 187, 0, 0, 0, 3, 80, 76, 84, 69, 0, 0, 255, 138, 120, 210, 87, 0, 0,
        0, 13, 73, 68, 65, 84, 120, 1, 1, 2, 0, 253, 255, 0, 0, 0, 2, 0, 1, 126, 5, 13, 210, 0, 0,
        0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    assert_pixel(&palette, rgba(0, 0, 255, 255));

    // 1x1 grayscale 16 with alpha 32.
    let gray_alpha = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4,
        0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 14, 73, 68, 65, 84, 120, 1, 1, 3, 0, 252, 255, 0, 16, 32,
        0, 67, 0, 49, 62, 83, 117, 13, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    assert_pixel(&gray_alpha, rgba(16, 16, 16, 32));
}

#[test]
fn png_round_trip_keeps_two_distinct_pixels() {
    let mut doc = Document::new(2, 1).unwrap();
    let id = only_layer(&doc);
    let left = rgba(10, 20, 30, 40);
    let right = rgba(200, 150, 100, 255);
    doc.set_pixel(id, 0, 0, left).unwrap();
    doc.set_pixel(id, 1, 0, right).unwrap();

    let bytes = png_bytes(&doc).unwrap();
    let opened = document_from_png(&bytes).unwrap();
    let opened_id = only_layer(&opened);

    assert_eq!(opened.width(), 2);
    assert_eq!(opened.height(), 1);
    assert_eq!(opened.layer_name(opened_id).unwrap(), "Layer 1");
    assert!(opened.is_visible(opened_id).unwrap());
    assert_eq!(opened.opacity(opened_id).unwrap().value(), 1.0);
    assert_eq!(opened.pixel(opened_id, 0, 0).unwrap(), Some(left));
    assert_eq!(opened.pixel(opened_id, 1, 0).unwrap(), Some(right));
    assert_eq!(doc.pixel(id, 0, 0).unwrap(), Some(left));
    assert_eq!(doc.pixel(id, 1, 0).unwrap(), Some(right));
}

#[test]
fn png_export_paints_opaque_red_over_blue_and_skips_a_hidden_layer() {
    let mut doc = Document::new(1, 1).unwrap();
    let bottom = only_layer(&doc);
    let blue = rgba(0, 0, 255, 255);
    let red = rgba(255, 0, 0, 255);
    doc.set_pixel(bottom, 0, 0, blue).unwrap();
    let top = doc.add_layer();
    doc.set_pixel(top, 0, 0, red).unwrap();

    let opened = document_from_png(&png_bytes(&doc).unwrap()).unwrap();
    assert_eq!(opened.pixel(only_layer(&opened), 0, 0).unwrap(), Some(red));

    doc.set_visible(top, false).unwrap();
    let opened = document_from_png(&png_bytes(&doc).unwrap()).unwrap();
    assert_eq!(opened.pixel(only_layer(&opened), 0, 0).unwrap(), Some(blue));
    assert_eq!(doc.pixel(top, 0, 0).unwrap(), Some(red));
    assert!(!doc.is_visible(top).unwrap());
    assert_eq!(doc.layer_ids().count(), 2);

    doc.set_visible(top, true).unwrap();
    doc.set_opacity(top, Opacity::new(0.5).unwrap()).unwrap();
    let opened = document_from_png(&png_bytes(&doc).unwrap()).unwrap();
    assert_eq!(
        opened.pixel(only_layer(&opened), 0, 0).unwrap(),
        Some(rgba(128, 0, 128, 255))
    );

    doc.set_opacity(top, Opacity::OPAQUE).unwrap();
    doc.set_pixel(top, 0, 0, rgba(255, 0, 0, 0)).unwrap();
    let opened = document_from_png(&png_bytes(&doc).unwrap()).unwrap();
    assert_eq!(opened.pixel(only_layer(&opened), 0, 0).unwrap(), Some(blue));
}

#[test]
fn png_preserves_layers_matches_opening_the_export() {
    let pixel = rgba(20, 40, 60, 80);
    let mut doc = Document::new(1, 1).unwrap();
    let id = only_layer(&doc);
    doc.set_pixel(id, 0, 0, pixel).unwrap();
    assert!(png_preserves_layers(&doc));
    assert_preserves_matches_reopen(&doc);

    doc.rename_layer(id, "Sketch").unwrap();
    assert_preserves_matches_reopen(&doc);
    doc.rename_layer(id, "Layer 1").unwrap();

    doc.set_visible(id, false).unwrap();
    assert_preserves_matches_reopen(&doc);
    doc.set_visible(id, true).unwrap();

    doc.set_opacity(id, Opacity::new(0.5).unwrap()).unwrap();
    assert_preserves_matches_reopen(&doc);
    doc.set_opacity(id, Opacity::OPAQUE).unwrap();

    doc.add_layer();
    assert_preserves_matches_reopen(&doc);
    assert!(!png_preserves_layers(&doc));
}

fn assert_preserves_matches_reopen(document: &Document) {
    let opened = document_from_png(&png_bytes(document).unwrap()).unwrap();
    assert_eq!(
        png_preserves_layers(document),
        same_layers(document, &opened)
    );
}

fn same_layers(document: &Document, opened: &Document) -> bool {
    let layers: Vec<_> = document.layer_ids().collect();
    let opened_layers: Vec<_> = opened.layer_ids().collect();
    layers.len() == opened_layers.len()
        && layers.iter().zip(opened_layers).all(|(id, opened_id)| {
            document.layer_name(*id).unwrap() == opened.layer_name(opened_id).unwrap()
                && document.is_visible(*id).unwrap() == opened.is_visible(opened_id).unwrap()
                && document.opacity(*id).unwrap() == opened.opacity(opened_id).unwrap()
                && document.pixel(*id, 0, 0).unwrap() == opened.pixel(opened_id, 0, 0).unwrap()
        })
}

#[test]
fn truncated_png_bytes_are_malformed_and_do_not_panic() {
    let doc = Document::new(1, 1).unwrap();
    let bytes = png_bytes(&doc).unwrap();
    let truncated = &bytes[..bytes.len() / 2];

    assert_eq!(
        document_from_png(truncated).unwrap_err(),
        PngError::MalformedBytes
    );
    assert_eq!(
        document_from_png(&[]).unwrap_err(),
        PngError::MalformedBytes
    );
    assert_eq!(
        document_from_png(b"not a png").unwrap_err(),
        PngError::MalformedBytes
    );
    assert_eq!(
        document_from_png(&bytes[..10]).unwrap_err(),
        PngError::MalformedBytes
    );
}

#[test]
fn zero_side_and_over_limit_png_headers_are_distinct_errors() {
    assert_eq!(
        document_from_png(&ihdr(0, 1)).unwrap_err(),
        PngError::ZeroSide
    );
    assert_eq!(
        document_from_png(&ihdr(1, 0)).unwrap_err(),
        PngError::ZeroSide
    );
    assert_eq!(
        document_from_png(&ihdr(0, 0)).unwrap_err(),
        PngError::ZeroSide
    );
    assert_eq!(
        document_from_png(&ihdr(8000, 8001)).unwrap_err(),
        PngError::TooManyPixels
    );
    assert_eq!(
        document_from_png(&ihdr(64_000_001, 1)).unwrap_err(),
        PngError::TooManyPixels
    );
    assert_eq!(
        document_from_png(&ihdr(u32::MAX, u32::MAX)).unwrap_err(),
        PngError::TooManyPixels
    );
}

#[test]
fn raster_from_png_keeps_a_transparent_pixel() {
    // 1x1 RGBA pixel 9, 8, 7, 0. A flattened export drops color under alpha 0.
    let png = [
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 156, 99, 224, 228, 96, 103, 0,
        0, 0, 79, 0, 25, 211, 140, 179, 204, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    let (width, height, pixels) = raster_from_png(&png).unwrap();
    assert_eq!((width, height), (1, 1));
    assert_eq!(pixels, vec![rgba(9, 8, 7, 0)]);
}
