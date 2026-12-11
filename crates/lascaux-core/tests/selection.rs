use lascaux_core::{
    CoverageMask, Selection, SelectionError, SelectionMode, combine, full, invert, polygon,
    rectangle,
};

fn rows(mask: &CoverageMask) -> Vec<Vec<u8>> {
    (0..mask.height())
        .map(|y| (0..mask.width()).map(|x| mask.coverage(x, y)).collect())
        .collect()
}

fn mask(samples: &[&[u8]]) -> CoverageMask {
    let height = u32::try_from(samples.len()).unwrap();
    let width = u32::try_from(samples[0].len()).unwrap();
    let flat: Vec<u8> = samples.iter().flat_map(|row| row.iter().copied()).collect();
    CoverageMask::try_from_samples(width, height, &flat).unwrap()
}

#[test]
fn rectangle_includes_the_half_open_range_and_clips_to_the_canvas() {
    let selected = rectangle(4, 3, 1, 1, 2, 1).unwrap();
    assert_eq!(
        rows(&selected),
        vec![vec![0, 0, 0, 0], vec![0, 255, 255, 0], vec![0, 0, 0, 0],]
    );

    let clipped = rectangle(4, 4, -2, -1, 3, 3).unwrap();
    assert_eq!(clipped.coverage(0, 0), 255);
    assert_eq!(clipped.coverage(0, 1), 255);
    assert_eq!(clipped.coverage(1, 0), 0);
    assert_eq!(clipped.coverage(0, 2), 0);

    let past_edge = rectangle(4, 3, 2, 1, 10, 1).unwrap();
    assert_eq!(past_edge.coverage(1, 1), 0);
    assert_eq!(past_edge.coverage(2, 1), 255);
    assert_eq!(past_edge.coverage(3, 1), 255);
    assert_eq!(past_edge.coverage(2, 0), 0);

    let miss = rectangle(4, 4, 10, 10, 2, 2).unwrap();
    assert!(
        rows(&miss)
            .iter()
            .all(|row| row.iter().all(|sample| *sample == 0))
    );
    let negative = rectangle(4, 4, i32::MIN, 0, 10, 2).unwrap();
    assert!(
        rows(&negative)
            .iter()
            .all(|row| row.iter().all(|sample| *sample == 0))
    );
    let overflow = rectangle(4, 4, i32::MAX, 0, 10, 1).unwrap();
    assert!(
        rows(&overflow)
            .iter()
            .all(|row| row.iter().all(|sample| *sample == 0))
    );

    assert_eq!(
        rectangle(4, 4, 0, 0, 0, 2).unwrap_err(),
        SelectionError::Empty
    );
    assert_eq!(
        rectangle(4, 4, 0, 0, 2, 0).unwrap_err(),
        SelectionError::Empty
    );
}

#[test]
fn polygon_includes_centers_and_counts_an_edge_as_inside() {
    let square = polygon(3, 3, &[[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 2.0]]).unwrap();
    assert_eq!(
        rows(&square),
        vec![vec![255, 255, 0], vec![255, 255, 0], vec![0, 0, 0]]
    );

    let on_edge = polygon(4, 3, &[[0.5, 0.5], [2.5, 0.5], [2.5, 2.5], [0.5, 2.5]]).unwrap();
    assert_eq!(on_edge.coverage(0, 0), 255, "corner center");
    assert_eq!(on_edge.coverage(1, 0), 255, "edge center");
    assert_eq!(on_edge.coverage(1, 1), 255, "interior");
    assert_eq!(on_edge.coverage(2, 2), 255, "far corner");
    assert_eq!(on_edge.coverage(3, 1), 0);

    let hypotenuse = polygon(4, 4, &[[0.0, 0.0], [4.0, 0.0], [0.0, 4.0]]).unwrap();
    assert_eq!(hypotenuse.coverage(0, 0), 255);
    assert_eq!(hypotenuse.coverage(1, 1), 255);
    assert_eq!(hypotenuse.coverage(1, 2), 255, "center on the edge");
    assert_eq!(hypotenuse.coverage(2, 2), 0);
}

#[test]
fn combine_distinguishes_inactive_from_an_empty_active_mask() {
    let incoming = mask(&[&[0, 255], &[128, 10]]);
    let zeros = mask(&[&[0, 0], &[0, 0]]);
    assert_eq!(
        combine(&Selection::Inactive, SelectionMode::Replace, &incoming),
        Selection::Active(incoming.clone())
    );
    assert_eq!(
        combine(&Selection::Inactive, SelectionMode::Add, &incoming),
        Selection::Active(incoming.clone())
    );
    assert_eq!(
        combine(&Selection::Inactive, SelectionMode::Intersect, &zeros),
        Selection::Active(zeros.clone())
    );
    assert_ne!(
        combine(&Selection::Inactive, SelectionMode::Intersect, &zeros),
        Selection::Inactive
    );
    assert_eq!(
        combine(&Selection::Inactive, SelectionMode::Subtract, &incoming),
        Selection::Inactive
    );

    let current = mask(&[&[10, 200], &[255, 0]]);
    let active = Selection::Active(current.clone());
    assert_eq!(
        combine(&active, SelectionMode::Replace, &incoming),
        Selection::Active(incoming.clone())
    );
    assert_eq!(
        rows(match &combine(&active, SelectionMode::Add, &incoming) {
            Selection::Active(mask) => mask,
            Selection::Inactive => panic!("add stays active"),
        }),
        vec![vec![10, 255], vec![255, 10]]
    );
    assert_eq!(
        rows(
            match &combine(&active, SelectionMode::Intersect, &incoming) {
                Selection::Active(mask) => mask,
                Selection::Inactive => panic!("intersect stays active"),
            }
        ),
        vec![vec![0, 200], vec![128, 0]]
    );
    let subtracted = match &combine(&active, SelectionMode::Subtract, &incoming) {
        Selection::Active(mask) => mask.clone(),
        Selection::Inactive => panic!("subtract stays active"),
    };
    for y in 0..2 {
        for x in 0..2 {
            let expected =
                u16::from(current.coverage(x, y)) * u16::from(255 - incoming.coverage(x, y)) / 255;
            assert_eq!(u16::from(subtracted.coverage(x, y)), expected);
        }
    }
    assert_eq!(
        combine(&active, SelectionMode::Subtract, &full(2, 2)),
        Selection::Active(zeros)
    );
}

#[test]
fn invert_subtracts_each_sample_from_255() {
    let source = mask(&[&[0, 255, 10]]);
    assert_eq!(rows(&invert(&source)), vec![vec![255, 0, 245]]);
}

#[test]
fn try_from_samples_accepts_every_byte_and_rejects_the_wrong_length() {
    let mask = CoverageMask::try_from_samples(1, 1, &[7]).unwrap();
    assert_eq!(mask.coverage(0, 0), 7);
    assert_eq!(
        CoverageMask::try_from_samples(2, 2, &[0, 0, 0]).unwrap_err(),
        SelectionError::Length
    );
}

#[test]
fn bad_polygons_fail_before_a_mask_is_built() {
    assert_eq!(
        polygon(2, 2, &[[0.0, 0.0], [1.0, 1.0]]).unwrap_err(),
        SelectionError::Empty
    );
    assert_eq!(
        polygon(2, 2, &[[f32::NAN, 0.0], [1.0, 0.0]]).unwrap_err(),
        SelectionError::Empty
    );
    assert_eq!(
        polygon(2, 2, &[[0.0, 0.0], [1.0, 0.0], [f32::INFINITY, 1.0]]).unwrap_err(),
        SelectionError::Invalid
    );
    let too_many = vec![[0.0, 0.0]; 100_001];
    assert_eq!(
        polygon(1, 1, &too_many).unwrap_err(),
        SelectionError::Excessive
    );
}

#[test]
fn polygon_rejects_excessive_work_and_keeps_extreme_coordinates() {
    let covered = polygon(
        4,
        4,
        &[
            [-f32::MAX, -f32::MAX],
            [f32::MAX, -f32::MAX],
            [f32::MAX, f32::MAX],
            [-f32::MAX, f32::MAX],
        ],
    )
    .unwrap();
    assert!(
        rows(&covered)
            .iter()
            .all(|row| row.iter().all(|sample| *sample == 255)),
        "a covering rectangle at the extremes of f32 stays inside"
    );

    let degenerate = polygon(4, 4, &[[1.0, 1.0], [1.0, 1.0], [1.0, 1.0]]).unwrap();
    assert_eq!(degenerate.width(), 4);
    assert_eq!(degenerate.height(), 4);

    let outside = polygon(
        4,
        4,
        &[[1.0e20, 1.0e20], [1.0e20, 1.0e20], [1.0e20 + 8.0, 1.0e20]],
    )
    .unwrap();
    assert!(
        rows(&outside)
            .iter()
            .all(|row| row.iter().all(|sample| *sample == 0))
    );

    let mut points = Vec::with_capacity(80_000);
    for index in 0..80_000 {
        let x = if index % 2 == 0 { 0.0 } else { 4.0 };
        points.push([x, (index % 4096) as f32]);
    }
    assert_eq!(
        polygon(4, 4096, &points).unwrap_err(),
        SelectionError::Excessive
    );
}
