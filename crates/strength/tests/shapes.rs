use std::sync::atomic::AtomicBool;

use slicer_strength::{Report, Risk, Solid, brace, measure};

type Shape = (Vec<[f32; 3]>, Vec<[u32; 3]>);

fn block(low: [f32; 3], high: [f32; 3]) -> Shape {
    let corner = |index: usize| std::array::from_fn(|axis| if index >> axis & 1 == 1 { high[axis] } else { low[axis] });
    let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    ((0..8).map(corner).collect(), sides.into_iter().flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]).collect())
}

fn measured(shapes: &[Shape], holes: &[Shape]) -> Report {
    let solid = |(vertices, triangles): &'_ Shape| (vertices.clone(), triangles.clone());
    let all: Vec<(Shape, bool)> = shapes.iter().map(|shape| (solid(shape), false)).chain(holes.iter().map(|shape| (solid(shape), true))).collect();
    let solids: Vec<Solid> =
        all.iter().map(|((vertices, triangles), is_hole)| Solid { vertices: vertices.clone(), triangles, is_hole: *is_hole }).collect();
    measure(&solids, 4, &AtomicBool::new(false)).expect("measured")
}

fn figure(neck: f32) -> Vec<Shape> {
    let side = neck / 2.0;
    vec![block([-10.0, -10.0, 0.0], [10.0, 10.0, 30.0]), block([-side, -side, 29.0], [side, side, 37.0]), block([-9.0, -9.0, 36.0], [9.0, 9.0, 54.0])]
}

#[test]
fn a_thin_neck_under_a_head_is_weak_where_it_is() {
    let report = measured(&figure(4.0), &[]);
    let [neck] = &report.joints[..] else { panic!("{:?}", report.joints) };
    assert!(neck.is_neck && neck.is_across_layers && neck.risk() == Risk::Fragile, "{neck:?}");
    assert!((neck.width - 4.0).abs() < 0.4, "{}", neck.width);
    assert!((29.5..=36.5).contains(&neck.center[2]) && neck.center[0].abs() < 0.5, "{:?}", neck.center);
    assert!(report.is_weak());
}

#[test]
fn a_core_makes_it_strong() {
    let mut shapes = figure(4.0);
    let report = measured(&shapes, &[]);
    let neck = &report.joints[0];
    shapes.push(brace(&neck.path(), neck.brace_width()).expect("a core"));
    assert!(!measured(&shapes, &[]).is_weak());
}

#[test]
fn thick_shapes_have_nothing_to_say() {
    for report in [measured(&figure(12.0), &[]), measured(&[block([0.0; 3], [30.0, 20.0, 10.0])], &[])] {
        assert!(report.waist.as_ref().is_none_or(|waist| (waist.width - 12.0).abs() < 0.8), "{:?}", report.waist);
        assert!(report.joints.is_empty() && report.bars.is_empty() && report.thin.is_empty(), "{report:?}");
    }
}

#[test]
fn a_bridge_beside_a_strong_neck_is_not_a_weak_neck() {
    let mut shapes = figure(12.0);
    shapes.push(block([7.8, 7.8, 29.0], [8.8, 8.8, 37.0]));
    assert!(!measured(&shapes, &[]).joints.iter().any(|joint| joint.risk() < Risk::Doubtful));
}

#[test]
fn rings_rods_sheets_and_holes_are_found() {
    let body = block([-10.0, -10.0, 0.0], [10.0, 10.0, 20.0]);
    let ring = measured(&[body.clone(), block([-5.0, -1.0, 19.0], [5.0, 1.0, 28.0])], &[block([-3.0, -2.0, 20.0], [3.0, 2.0, 26.0])]);
    assert!(ring.bars.iter().any(|bar| bar.is_held_at_both_ends && (bar.width - 2.0).abs() < 0.4), "{:?}", ring.bars);
    let rod = measured(&[body.clone(), block([9.0, -0.75, 10.0], [30.0, 0.75, 11.5])], &[]);
    assert!(rod.bars.iter().any(|bar| !bar.is_held_at_both_ends && (bar.width - 1.5).abs() < 0.4), "{:?}", rod.bars);
    let sheet = measured(&[body, block([9.0, -10.0, 0.0], [30.0, 10.0, 0.8])], &[]);
    assert!(sheet.thin.iter().any(|thin| thin.width < 1.2 && thin.size[0] > 15.0), "{:?}", sheet.thin);
}

#[test]
fn broken_and_empty_shapes_are_refused_or_survive() {
    let stop = AtomicBool::new(false);
    assert!(measure(&[], 2, &stop).is_none());
    let (vertices, mut triangles) = block([0.0; 3], [10.0; 3]);
    let outside = [[0, 1, 99]];
    assert!(measure(&[Solid { vertices: vertices.clone(), triangles: &outside, is_hole: false }], 2, &stop).is_none());
    triangles.truncate(9);
    assert!(measure(&[Solid { vertices: vertices.clone(), triangles: &triangles, is_hole: false }], 2, &stop).is_some());
    let broken: Vec<[f32; 3]> = vertices.iter().map(|_| [f32::NAN; 3]).collect();
    assert!(measure(&[Solid { vertices: broken, triangles: &triangles, is_hole: false }], 2, &stop).is_none());
    assert!(measure(&[Solid { vertices, triangles: &triangles, is_hole: false }], 2, &AtomicBool::new(true)).is_none());
}

#[test]
fn necks_are_measured_in_every_direction() {
    for (step, neck) in [1.5_f32, 2.0, 3.0, 4.0, 5.0].into_iter().enumerate() {
        for turn in 0..4 {
            let (first, second) = ((turn as f64 * 0.41 + step as f64 * 0.17).sin_cos(), (turn as f64 * 0.83 + step as f64 * 0.29).sin_cos());
            let turned = |[x, y, z]: [f32; 3]| {
                let [x, y, z] = [x, y, z - 27.0].map(f64::from);
                let (y, z) = (y * first.1 - z * first.0, y * first.0 + z * first.1);
                [x * second.1 - y * second.0, x * second.0 + y * second.1, z].map(|value| value as f32)
            };
            let shapes: Vec<Shape> = figure(neck).into_iter().map(|(vertices, triangles)| (vertices.into_iter().map(turned).collect(), triangles)).collect();
            let report = measured(&shapes, &[]);
            let is_there = |width: f64, center: [f64; 3]| (width - f64::from(neck)).abs() < 0.6 && center.iter().map(|value| value * value).sum::<f64>().sqrt() < 12.0;
            assert!(report.waist.as_ref().is_some_and(|waist| is_there(waist.width, waist.center)), "neck {neck} turn {turn}: {:?}", report.waist);
            let is_listed = report.joints.iter().any(|joint| is_there(joint.width, joint.center) && joint.risk() == Risk::Fragile);
            assert!(is_listed || neck > 2.0, "neck {neck} turn {turn}: {:?}", report.joints);
        }
    }
}

#[test]
fn far_too_many_tall_triangles_are_refused_before_they_are_listed() {
    let (vertices, mut triangles) = block([0.0; 3], [4.0, 4.0, 200.0]);
    triangles.extend(std::iter::repeat_n([0, 4, 5], 3_000_000));
    assert!(measure(&[Solid { vertices, triangles: &triangles, is_hole: false }], 2, &AtomicBool::new(false)).is_none());
}
