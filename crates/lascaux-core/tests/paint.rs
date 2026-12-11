use lascaux_core::{
    CoverageMask, Document, DocumentError, LayerId, Opacity, PaintError, PreviewPatch, Rgba,
    Stroke, StrokePreview, StrokeTool, paint_stroke,
};

fn px(r: u8, g: u8, b: u8, a: u8) -> Rgba {
    Rgba { r, g, b, a }
}

fn solid(width: u32, height: u32, pixel: Rgba) -> (Document, LayerId) {
    let mut document = Document::new(width, height).unwrap();
    let id = document.layer_ids().next().unwrap();
    for y in 0..height {
        for x in 0..width {
            document.set_pixel(id, x, y, pixel).unwrap();
        }
    }
    (document, id)
}

fn stroke(layer: LayerId, tool: StrokeTool, points: Vec<[f32; 2]>) -> Stroke {
    Stroke {
        layer,
        tool,
        color: [255, 0, 0],
        diameter: 1.0,
        opacity: 1.0,
        points,
    }
}

fn assert_pixel(document: &Document, id: LayerId, x: u32, y: u32, pixel: Rgba) {
    assert_eq!(document.pixel(id, x, y).unwrap(), Some(pixel), "{x},{y}");
}

#[test]
fn one_pixel_brush_paints_the_pixel_under_the_pointer() {
    let clear = Rgba::TRANSPARENT;
    let (document, id) = solid(2, 2, clear);
    let painted = paint_stroke(
        &document,
        &stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]),
        None,
    )
    .unwrap()
    .unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 0, 0, 255));
    assert_pixel(&painted, id, 1, 0, clear);
    assert_pixel(&painted, id, 0, 1, clear);
    assert_pixel(&painted, id, 1, 1, clear);
    assert_pixel(&document, id, 0, 0, clear);
}

#[test]
fn a_fast_stroke_fills_the_pixels_between_its_samples() {
    let clear = Rgba::TRANSPARENT;
    let (document, id) = solid(5, 1, clear);
    let painted = paint_stroke(
        &document,
        &stroke(id, StrokeTool::Brush, vec![[0.5, 0.5], [4.5, 0.5]]),
        None,
    )
    .unwrap()
    .unwrap();
    for x in 0..5 {
        assert_pixel(&painted, id, x, 0, px(255, 0, 0, 255));
    }
}

#[test]
fn brush_opacity_blends_once_onto_white() {
    let white = px(255, 255, 255, 255);
    let (document, id) = solid(1, 1, white);
    let mut dab = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    dab.opacity = 0.5;
    let painted = paint_stroke(&document, &dab, None).unwrap().unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 128, 128, 255));
}

#[test]
fn repeated_samples_on_one_pixel_do_not_stack_opacity() {
    let white = px(255, 255, 255, 255);
    let (document, id) = solid(1, 1, white);
    let mut dab = stroke(
        id,
        StrokeTool::Brush,
        vec![[0.5, 0.5], [0.5, 0.5], [0.6, 0.5]],
    );
    dab.opacity = 0.5;
    let painted = paint_stroke(&document, &dab, None).unwrap().unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 128, 128, 255));
}

#[test]
fn eraser_scales_alpha_and_full_opacity_clears_the_pixel() {
    let pixel = px(10, 20, 30, 200);
    let (document, id) = solid(1, 2, pixel);
    let mut half = stroke(id, StrokeTool::Eraser, vec![[0.5, 0.5]]);
    half.opacity = 0.5;
    let faded = paint_stroke(&document, &half, None).unwrap().unwrap();
    assert_pixel(&faded, id, 0, 0, px(10, 20, 30, 100));
    assert_pixel(&faded, id, 0, 1, pixel);

    let cleared = paint_stroke(
        &document,
        &stroke(id, StrokeTool::Eraser, vec![[0.5, 1.5]]),
        None,
    )
    .unwrap()
    .unwrap();
    assert_pixel(&cleared, id, 0, 1, Rgba::TRANSPARENT);
    assert_pixel(&cleared, id, 0, 0, pixel);
}

#[test]
fn a_stroke_paints_only_the_named_layer() {
    let red = px(255, 0, 0, 255);
    let blue = px(0, 0, 255, 255);
    let (mut document, bottom) = solid(1, 1, red);
    let top = document.add_layer();
    document.set_pixel(top, 0, 0, blue).unwrap();
    document
        .set_opacity(top, Opacity::new(0.4).unwrap())
        .unwrap();
    let name = document.layer_name(bottom).unwrap().to_string();

    let mut dab = stroke(bottom, StrokeTool::Brush, vec![[0.2, 0.8]]);
    dab.color = [0, 255, 0];
    let painted = paint_stroke(&document, &dab, None).unwrap().unwrap();
    assert_pixel(&painted, bottom, 0, 0, px(0, 255, 0, 255));
    assert_pixel(&painted, top, 0, 0, blue);
    assert_eq!(painted.layer_ids().collect::<Vec<_>>(), vec![bottom, top]);
    assert_eq!(painted.layer_name(bottom).unwrap(), name);
    assert!(painted.is_visible(bottom).unwrap());
    assert_eq!(painted.opacity(top).unwrap().value(), 0.4);
    assert_pixel(&document, bottom, 0, 0, red);
}

#[test]
fn strokes_outside_the_canvas_and_zero_opacity_change_nothing() {
    let pixel = px(1, 2, 3, 4);
    let (document, id) = solid(2, 2, pixel);
    assert!(
        paint_stroke(
            &document,
            &stroke(id, StrokeTool::Brush, vec![[-4.0, -4.0], [-3.0, 0.5]]),
            None,
        )
        .unwrap()
        .is_none()
    );
    let mut clear = stroke(id, StrokeTool::Eraser, vec![[0.5, 0.5]]);
    clear.opacity = 0.0;
    assert!(paint_stroke(&document, &clear, None).unwrap().is_none());
    assert_pixel(&document, id, 0, 0, pixel);
}

#[test]
fn a_stamp_on_the_pixel_edge_still_marks_that_pixel() {
    let (document, id) = solid(1, 1, Rgba::TRANSPARENT);
    let painted = paint_stroke(
        &document,
        &stroke(id, StrokeTool::Brush, vec![[0.0, 0.0]]),
        None,
    )
    .unwrap()
    .unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 0, 0, 255));
}

#[test]
fn invalid_strokes_fail_before_changing_pixels() {
    let (document, id) = solid(1, 1, Rgba::TRANSPARENT);
    let missing = stroke(LayerId::from_raw(99), StrokeTool::Brush, vec![[0.5, 0.5]]);
    assert_eq!(
        paint_stroke(&document, &missing, None).unwrap_err(),
        PaintError::Document(DocumentError::MissingLayer)
    );

    let mut bad_size = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    for diameter in [0.0, -2.0, f32::NAN, f32::INFINITY] {
        bad_size.diameter = diameter;
        assert_eq!(
            paint_stroke(&document, &bad_size, None).unwrap_err(),
            PaintError::InvalidSize
        );
    }

    let empty = stroke(id, StrokeTool::Brush, vec![]);
    assert_eq!(
        paint_stroke(&document, &empty, None).unwrap_err(),
        PaintError::EmptyStroke
    );

    let infinite = stroke(id, StrokeTool::Brush, vec![[f32::NAN, 0.5]]);
    assert_eq!(
        paint_stroke(&document, &infinite, None).unwrap_err(),
        PaintError::InvalidPoint
    );

    let mut bad_opacity = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    bad_opacity.opacity = 1.5;
    assert_eq!(
        paint_stroke(&document, &bad_opacity, None).unwrap_err(),
        PaintError::Document(DocumentError::InvalidOpacity)
    );
    assert_pixel(&document, id, 0, 0, Rgba::TRANSPARENT);
}

#[test]
fn an_excessive_stroke_fails_before_changing_pixels() {
    let (document, id) = solid(4, 1, Rgba::TRANSPARENT);
    let mut huge = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    huge.diameter = 8_193.0;
    assert_eq!(
        paint_stroke(&document, &huge, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let mut many = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]; 100_001]);
    many.diameter = 4.0;
    assert_eq!(
        paint_stroke(&document, &many, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let overflow = stroke(
        id,
        StrokeTool::Brush,
        vec![[f32::MAX, 0.5], [f32::MIN, 0.5]],
    );
    assert_eq!(
        paint_stroke(&document, &overflow, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let wide = Document::new(200_000, 1).unwrap();
    let wide_id = wide.layer_ids().next().unwrap();
    let long = stroke(
        wide_id,
        StrokeTool::Brush,
        vec![[0.5, 0.5], [199_999.5, 0.5]],
    );
    assert_eq!(
        paint_stroke(&wide, &long, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let canvas = Document::new(256, 256).unwrap();
    let canvas_id = canvas.layer_ids().next().unwrap();
    let mut heavy = stroke(canvas_id, StrokeTool::Brush, vec![[10.0, 10.0]; 4_000]);
    heavy.diameter = 8_192.0;
    assert_eq!(
        paint_stroke(&canvas, &heavy, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let mut covered = stroke(canvas_id, StrokeTool::Brush, vec![[10.0, 10.0]]);
    covered.diameter = 8_192.0;
    let painted = paint_stroke(&canvas, &covered, None).unwrap().unwrap();
    assert_pixel(&painted, canvas_id, 0, 0, px(255, 0, 0, 255));
    assert_pixel(&painted, canvas_id, 255, 255, px(255, 0, 0, 255));
    assert_pixel(&document, id, 0, 0, Rgba::TRANSPARENT);
    assert_pixel(&wide, wide_id, 0, 0, Rgba::TRANSPARENT);
    assert_pixel(&canvas, canvas_id, 10, 10, Rgba::TRANSPARENT);
}

fn mask(width: u32, height: u32, samples: &[u8]) -> CoverageMask {
    CoverageMask::try_from_samples(width, height, samples).unwrap()
}

#[test]
fn coverage_gates_pixels_and_scales_partial_opacity() {
    let white = px(255, 255, 255, 255);
    let (document, id) = solid(3, 1, white);
    let dab = stroke(
        id,
        StrokeTool::Brush,
        vec![[0.5, 0.5], [1.5, 0.5], [2.5, 0.5]],
    );
    let bare = paint_stroke(&document, &dab, None).unwrap().unwrap();
    assert_pixel(&bare, id, 0, 0, px(255, 0, 0, 255));
    assert_pixel(&bare, id, 1, 0, px(255, 0, 0, 255));
    assert_pixel(&bare, id, 2, 0, px(255, 0, 0, 255));

    let full = mask(3, 1, &[255, 255, 255]);
    let covered = paint_stroke(&document, &dab, Some(&full)).unwrap().unwrap();
    assert_pixel(&covered, id, 1, 0, bare.pixel(id, 1, 0).unwrap().unwrap());

    let outside = mask(3, 1, &[0, 255, 0]);
    let gated = paint_stroke(&document, &dab, Some(&outside))
        .unwrap()
        .unwrap();
    assert_pixel(&gated, id, 0, 0, white);
    assert_pixel(&gated, id, 1, 0, px(255, 0, 0, 255));
    assert_pixel(&gated, id, 2, 0, white);

    let zeros = mask(3, 1, &[0, 0, 0]);
    assert!(
        paint_stroke(&document, &dab, Some(&zeros))
            .unwrap()
            .is_none()
    );
    assert_pixel(&document, id, 1, 0, white);

    let partial = mask(3, 1, &[0, 128, 0]);
    let blended = paint_stroke(&document, &dab, Some(&partial))
        .unwrap()
        .unwrap();
    let opacity = 128.0 / 255.0;
    let src_a = opacity;
    let dst_a = 1.0;
    let out_a = src_a + dst_a * (1.0 - src_a);
    let keep = dst_a * (1.0 - src_a);
    let channel = |src: f32, dst: f32| {
        let mixed = (src * src_a + dst * keep) / out_a;
        mixed.round().clamp(0.0, 255.0) as u8
    };
    let expected = px(
        channel(255.0, 255.0),
        channel(0.0, 255.0),
        channel(0.0, 255.0),
        (out_a * 255.0).round() as u8,
    );
    assert_ne!(expected, px(255, 0, 0, 255));
    assert_pixel(&blended, id, 1, 0, expected);
    assert_pixel(&blended, id, 0, 0, white);
    assert_pixel(&document, id, 1, 0, white);

    let wrong = mask(1, 1, &[255]);
    assert_eq!(
        paint_stroke(&document, &dab, Some(&wrong)).unwrap_err(),
        PaintError::CoverageSize
    );
    assert_pixel(&document, id, 0, 0, white);
}

fn apply_patch(image: &mut [u8], canvas_width: u32, patch: &PreviewPatch) {
    let stride = canvas_width as usize * 4;
    let row_bytes = patch.width as usize * 4;
    for row in 0..patch.height as usize {
        let src = row * row_bytes;
        let dst = (patch.y as usize + row) * stride + patch.x as usize * 4;
        image[dst..dst + row_bytes].copy_from_slice(&patch.rgba[src..src + row_bytes]);
    }
}

fn assert_same_pixels(left: &Document, right: &Document, id: LayerId) {
    assert_eq!(left.width(), right.width());
    assert_eq!(left.height(), right.height());
    for y in 0..left.height() {
        for x in 0..left.width() {
            assert_eq!(
                left.pixel(id, x, y).unwrap(),
                right.pixel(id, x, y).unwrap(),
                "{x},{y}"
            );
        }
    }
}

fn preview_one_point_at_a_time(
    document: &Document,
    stroke: &Stroke,
    coverage: Option<&CoverageMask>,
) -> (Document, Vec<u8>) {
    let mut image = document.composite_rgba8();
    let mut first = stroke.clone();
    first.points.truncate(1);
    let mut preview = StrokePreview::start(document, &first, coverage)
        .unwrap()
        .unwrap();
    if let Some(patch) = preview.take_patch() {
        apply_patch(&mut image, document.width(), &patch);
    }
    assert!(preview.take_patch().is_none());
    for point in stroke.points.iter().skip(1) {
        preview.append(&[*point], coverage).unwrap();
        if let Some(patch) = preview.take_patch() {
            apply_patch(&mut image, document.width(), &patch);
        }
        assert!(preview.take_patch().is_none());
    }
    assert_eq!(image, preview.document().composite_rgba8());
    (preview.document().clone(), image)
}

#[test]
fn an_incremental_preview_matches_one_paint_and_patches_the_composite() {
    let white = px(255, 255, 255, 255);
    let (document, id) = solid(12, 8, white);
    let mut dab = stroke(
        id,
        StrokeTool::Brush,
        vec![[1.5, 2.5], [3.2, 2.5], [6.0, 4.0], [9.5, 6.5]],
    );
    dab.diameter = 4.0;
    dab.opacity = 0.45;
    dab.color = [20, 40, 180];
    let direct = paint_stroke(&document, &dab, None).unwrap().unwrap();
    let (preview, patched) = preview_one_point_at_a_time(&document, &dab, None);
    assert_same_pixels(&preview, &direct, id);
    assert_eq!(patched, direct.composite_rgba8());
    assert_pixel(&document, id, 1, 2, white);

    let mut whole = StrokePreview::start(&document, &dab, None)
        .unwrap()
        .unwrap();
    assert_same_pixels(whole.document(), &direct, id);
    let mut folded = document.composite_rgba8();
    apply_patch(&mut folded, document.width(), &whole.take_patch().unwrap());
    assert_eq!(folded, direct.composite_rgba8());
}

#[test]
fn an_incremental_eraser_and_coverage_mask_match_one_paint() {
    let white = px(255, 255, 255, 255);
    let (document, id) = solid(8, 4, white);
    let mut eraser = stroke(
        id,
        StrokeTool::Eraser,
        vec![[1.2, 1.2], [2.0, 1.2], [4.5, 2.5]],
    );
    eraser.diameter = 3.0;
    eraser.opacity = 0.5;
    let direct = paint_stroke(&document, &eraser, None).unwrap().unwrap();
    let (preview, _) = preview_one_point_at_a_time(&document, &eraser, None);
    assert_same_pixels(&preview, &direct, id);

    let mut samples = vec![0; 8 * 4];
    samples[8 + 1] = 128;
    samples[8 + 2] = 255;
    let coverage = mask(8, 4, &samples);
    let gated = paint_stroke(&document, &eraser, Some(&coverage))
        .unwrap()
        .unwrap();
    let (preview, patched) = preview_one_point_at_a_time(&document, &eraser, Some(&coverage));
    assert_same_pixels(&preview, &gated, id);
    assert_eq!(patched, gated.composite_rgba8());
}

#[test]
fn a_preview_on_a_lower_layer_patches_only_the_composited_change() {
    let (mut document, bottom) = solid(6, 6, px(255, 0, 0, 255));
    let top = document.add_layer();
    for y in 0..6 {
        for x in 0..6 {
            document.set_pixel(top, x, y, px(0, 0, 255, 128)).unwrap();
        }
    }
    let before = document.composite_rgba8();
    let mut dab = stroke(bottom, StrokeTool::Brush, vec![[1.5, 1.5], [3.5, 2.5]]);
    dab.color = [0, 180, 0];
    dab.diameter = 2.0;
    dab.opacity = 0.7;
    let direct = paint_stroke(&document, &dab, None).unwrap().unwrap();
    let (preview, patched) = preview_one_point_at_a_time(&document, &dab, None);
    assert_same_pixels(&preview, &direct, bottom);
    assert_same_pixels(&preview, &direct, top);
    assert_eq!(patched, direct.composite_rgba8());
    assert_eq!(document.composite_rgba8(), before);
}

#[test]
fn an_incremental_preview_rejects_when_extensions_pass_the_stamp_limit() {
    let document = Document::new(130_002, 1).unwrap();
    let id = document.layer_ids().next().unwrap();
    let start = [0.5, 0.5];
    let middle = [100_000.5, 0.5];
    let end = [130_000.5, 0.5];
    let first = stroke(id, StrokeTool::Brush, vec![start, middle]);
    let second = stroke(id, StrokeTool::Brush, vec![middle, end]);
    let whole = stroke(id, StrokeTool::Brush, vec![start, middle, end]);

    let painted_first = paint_stroke(&document, &first, None).unwrap().unwrap();
    let mut preview = StrokePreview::start(&document, &first, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        preview.document().composite_rgba8(),
        painted_first.composite_rgba8()
    );

    let painted_second = paint_stroke(&document, &second, None).unwrap().unwrap();
    let alone = StrokePreview::start(&document, &second, None)
        .unwrap()
        .unwrap();
    assert_eq!(
        alone.document().composite_rgba8(),
        painted_second.composite_rgba8()
    );

    assert_eq!(
        preview.append(&[end], None).unwrap_err(),
        PaintError::ExcessiveStroke
    );
    assert_eq!(preview.applied(), 2);
    assert_eq!(
        preview.document().composite_rgba8(),
        painted_first.composite_rgba8()
    );
    assert_eq!(
        paint_stroke(&document, &whole, None).unwrap_err(),
        PaintError::ExcessiveStroke
    );
}
