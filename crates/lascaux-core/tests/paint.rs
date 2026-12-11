use lascaux_core::{
    Document, DocumentError, LayerId, Opacity, PaintError, Rgba, Stroke, StrokeTool, paint_stroke,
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
    let painted = paint_stroke(&document, &stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]))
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
    let painted = paint_stroke(&document, &dab).unwrap().unwrap();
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
    let painted = paint_stroke(&document, &dab).unwrap().unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 128, 128, 255));
}

#[test]
fn eraser_scales_alpha_and_full_opacity_clears_the_pixel() {
    let pixel = px(10, 20, 30, 200);
    let (document, id) = solid(1, 2, pixel);
    let mut half = stroke(id, StrokeTool::Eraser, vec![[0.5, 0.5]]);
    half.opacity = 0.5;
    let faded = paint_stroke(&document, &half).unwrap().unwrap();
    assert_pixel(&faded, id, 0, 0, px(10, 20, 30, 100));
    assert_pixel(&faded, id, 0, 1, pixel);

    let cleared = paint_stroke(&document, &stroke(id, StrokeTool::Eraser, vec![[0.5, 1.5]]))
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
    let painted = paint_stroke(&document, &dab).unwrap().unwrap();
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
        )
        .unwrap()
        .is_none()
    );
    let mut clear = stroke(id, StrokeTool::Eraser, vec![[0.5, 0.5]]);
    clear.opacity = 0.0;
    assert!(paint_stroke(&document, &clear).unwrap().is_none());
    assert_pixel(&document, id, 0, 0, pixel);
}

#[test]
fn a_stamp_on_the_pixel_edge_still_marks_that_pixel() {
    let (document, id) = solid(1, 1, Rgba::TRANSPARENT);
    let painted = paint_stroke(&document, &stroke(id, StrokeTool::Brush, vec![[0.0, 0.0]]))
        .unwrap()
        .unwrap();
    assert_pixel(&painted, id, 0, 0, px(255, 0, 0, 255));
}

#[test]
fn invalid_strokes_fail_before_changing_pixels() {
    let (document, id) = solid(1, 1, Rgba::TRANSPARENT);
    let missing = stroke(LayerId::from_raw(99), StrokeTool::Brush, vec![[0.5, 0.5]]);
    assert_eq!(
        paint_stroke(&document, &missing).unwrap_err(),
        PaintError::Document(DocumentError::MissingLayer)
    );

    let mut bad_size = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    for diameter in [0.0, -2.0, f32::NAN, f32::INFINITY] {
        bad_size.diameter = diameter;
        assert_eq!(
            paint_stroke(&document, &bad_size).unwrap_err(),
            PaintError::InvalidSize
        );
    }

    let empty = stroke(id, StrokeTool::Brush, vec![]);
    assert_eq!(
        paint_stroke(&document, &empty).unwrap_err(),
        PaintError::EmptyStroke
    );

    let infinite = stroke(id, StrokeTool::Brush, vec![[f32::NAN, 0.5]]);
    assert_eq!(
        paint_stroke(&document, &infinite).unwrap_err(),
        PaintError::InvalidPoint
    );

    let mut bad_opacity = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]]);
    bad_opacity.opacity = 1.5;
    assert_eq!(
        paint_stroke(&document, &bad_opacity).unwrap_err(),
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
        paint_stroke(&document, &huge).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let mut many = stroke(id, StrokeTool::Brush, vec![[0.5, 0.5]; 100_001]);
    many.diameter = 4.0;
    assert_eq!(
        paint_stroke(&document, &many).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let overflow = stroke(
        id,
        StrokeTool::Brush,
        vec![[f32::MAX, 0.5], [f32::MIN, 0.5]],
    );
    assert_eq!(
        paint_stroke(&document, &overflow).unwrap_err(),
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
        paint_stroke(&wide, &long).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let canvas = Document::new(256, 256).unwrap();
    let canvas_id = canvas.layer_ids().next().unwrap();
    let mut heavy = stroke(canvas_id, StrokeTool::Brush, vec![[10.0, 10.0]; 4_000]);
    heavy.diameter = 8_192.0;
    assert_eq!(
        paint_stroke(&canvas, &heavy).unwrap_err(),
        PaintError::ExcessiveStroke
    );

    let mut covered = stroke(canvas_id, StrokeTool::Brush, vec![[10.0, 10.0]]);
    covered.diameter = 8_192.0;
    let painted = paint_stroke(&canvas, &covered).unwrap().unwrap();
    assert_pixel(&painted, canvas_id, 0, 0, px(255, 0, 0, 255));
    assert_pixel(&painted, canvas_id, 255, 255, px(255, 0, 0, 255));
    assert_pixel(&document, id, 0, 0, Rgba::TRANSPARENT);
    assert_pixel(&wide, wide_id, 0, 0, Rgba::TRANSPARENT);
    assert_pixel(&canvas, canvas_id, 10, 10, Rgba::TRANSPARENT);
}
