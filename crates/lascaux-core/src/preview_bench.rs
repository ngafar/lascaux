use std::time::Instant;

use crate::{
    Document, LayerId, Rgba, Stroke, StrokePreview, StrokeStyle, StrokeTool, paint_stroke,
};

fn fill(document: &Document, id: LayerId, pixel: Rgba) -> Document {
    document
        .edit_layer_pixels(id, |pixels| {
            for stored in pixels {
                *stored = pixel;
            }
        })
        .unwrap()
}

fn layered(size: u32, layers: usize) -> (Document, LayerId) {
    let mut document = Document::new(size, size).unwrap();
    let bottom = document.layer_ids().next().unwrap();
    document = fill(
        &document,
        bottom,
        Rgba {
            r: 240,
            g: 240,
            b: 240,
            a: 255,
        },
    );
    for index in 1..layers {
        let id = document.add_layer();
        let shade = 40 + (index as u8) * 20;
        document = fill(
            &document,
            id,
            Rgba {
                r: shade,
                g: shade,
                b: 80,
                a: 255,
            },
        );
    }
    let top = document.layer_ids().last().unwrap();
    (document, top)
}

fn stroke(layer: LayerId, points: Vec<[f32; 2]>) -> Stroke {
    Stroke {
        layer,
        tool: StrokeTool::Brush,
        color: [20, 40, 180],
        diameter: 32.0,
        opacity: 0.45,
        points,
    }
}

fn points(size: u32, count: usize) -> Vec<[f32; 2]> {
    let start = 48.0;
    let end = size as f32 - 48.0;
    (0..count)
        .map(|index| {
            let t = index as f32 / (count.saturating_sub(1).max(1)) as f32;
            let x = start + (end - start) * t;
            [x, size as f32 * 0.5]
        })
        .collect()
}

fn full_frame(document: &Document, stroke: &Stroke) -> usize {
    let samples = stroke.points.clone();
    let mut stroked = stroke.clone();
    stroked.points = samples;
    let painted = paint_stroke(document, &stroked, None)
        .unwrap()
        .expect("full preview paints");
    painted.composite_rgba8().len()
}

fn time_ms(iterations: usize, mut frame: impl FnMut()) -> f64 {
    let start = Instant::now();
    for _ in 0..iterations {
        frame();
    }
    start.elapsed().as_secs_f64() * 1_000.0 / iterations as f64
}

fn median(samples: &mut [f64]) -> f64 {
    samples.sort_by(f64::total_cmp);
    samples[samples.len() / 2]
}

struct Stats {
    median_ms: f64,
    low_ms: f64,
    high_ms: f64,
    bytes: usize,
}

fn stats(samples: &mut [f64], bytes: usize) -> Stats {
    let low_ms = samples.iter().copied().fold(f64::MAX, f64::min);
    let high_ms = samples.iter().copied().fold(f64::MIN, f64::max);
    Stats {
        median_ms: median(samples),
        low_ms,
        high_ms,
        bytes,
    }
}

#[test]
#[ignore]
fn preview_frame_cost() {
    const RUNS: usize = 5;
    const STILL_FRAMES: usize = 8;
    const MOVE_FRAMES: usize = 16;
    println!("size\tlayers\tmode\tpath\tmedian_ms\tlow_ms\thigh_ms\tupload_bytes\truns");
    for size in [1024, 2048, 4096] {
        for layers in [1, 4] {
            let (document, layer) = layered(size, layers);
            let samples = points(size, MOVE_FRAMES);
            let full = stroke(layer, samples.clone());
            let direct = paint_stroke(&document, &full, None).unwrap().unwrap();

            let mut full_still = Vec::with_capacity(RUNS);
            let mut full_moved = Vec::with_capacity(RUNS);
            let mut cache_still = Vec::with_capacity(RUNS);
            let mut cache_moved = Vec::with_capacity(RUNS);
            let mut patch_bytes = Vec::new();
            let canvas_bytes = (size as usize) * (size as usize) * 4;
            for _ in 0..RUNS {
                full_still.push(time_ms(STILL_FRAMES, || {
                    assert_eq!(full_frame(&document, &full), canvas_bytes);
                }));
                let mut preview =
                    StrokePreview::start(&document, &stroke(layer, vec![samples[0]]), None)
                        .unwrap()
                        .unwrap();
                assert!(preview.take_patch().is_some());
                cache_still.push(time_ms(STILL_FRAMES, || {
                    assert!(preview.matches(
                        &document,
                        StrokeStyle {
                            layer,
                            tool: StrokeTool::Brush,
                            color: [20, 40, 180],
                            diameter: 32.0,
                            opacity: 0.45,
                        },
                        None,
                    ));
                    assert_eq!(preview.applied(), 1);
                    assert!(preview.take_patch().is_none());
                }));
            }
            for _ in 0..RUNS {
                let mut moved = 0.0;
                for frame in 1..=MOVE_FRAMES {
                    let growing = stroke(layer, samples[..frame].to_vec());
                    let start = Instant::now();
                    assert_eq!(full_frame(&document, &growing), canvas_bytes);
                    moved += start.elapsed().as_secs_f64() * 1_000.0;
                }
                full_moved.push(moved / MOVE_FRAMES as f64);

                let mut preview =
                    StrokePreview::start(&document, &stroke(layer, vec![samples[0]]), None)
                        .unwrap()
                        .unwrap();
                let _ = preview.take_patch();
                let mut moved = 0.0;
                for point in samples.iter().skip(1) {
                    let start = Instant::now();
                    preview.append(&[*point], None).unwrap();
                    let patch = preview.take_patch();
                    moved += start.elapsed().as_secs_f64() * 1_000.0;
                    let bytes = patch.as_ref().map(|patch| patch.rgba.len()).unwrap_or(0);
                    assert!(bytes < canvas_bytes, "patch covers the whole canvas");
                    patch_bytes.push(bytes);
                }
                cache_moved.push(moved / (MOVE_FRAMES - 1) as f64);
                assert_eq!(
                    preview.document().composite_rgba8(),
                    direct.composite_rgba8()
                );
            }
            patch_bytes.sort_unstable();
            let moved_bytes = patch_bytes[patch_bytes.len() / 2];
            let full_bytes = (size as usize) * (size as usize) * 4;
            for (mode, path, samples, bytes) in [
                ("still", "full", &mut full_still, full_bytes),
                ("moved", "full", &mut full_moved, full_bytes),
                ("still", "cached", &mut cache_still, 0),
                ("moved", "cached", &mut cache_moved, moved_bytes),
            ] {
                let stats = stats(samples, bytes);
                println!(
                    "{size}\t{layers}\t{mode}\t{path}\t{:.3}\t{:.3}\t{:.3}\t{}\t{RUNS}",
                    stats.median_ms, stats.low_ms, stats.high_ms, stats.bytes
                );
            }
        }
    }
}
