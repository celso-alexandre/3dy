use std::f64::consts::PI;

use slicer_mcp::{Area, BrushAction, BrushNote, BrushProblem, BrushRequest, Brushed, Control, EyeColors, Partner, Pictures, Sticker};
use slicer_model::{Document, PartPaint, Placement};

use super::*;
use crate::picture::tests::{document, drawn, object, painter, request};
use crate::picture::{Drawn, Painter};

struct Scene {
    painter: Painter,
    document: Document,
    drawn: Drawn,
}

fn scene(document: Document, angle: &str, marks: &[&str]) -> Scene {
    let painter = painter();
    let mut wanted = request(object(), &[angle]);
    wanted.document = document.clone();
    wanted.grid = true;
    wanted.marks = marks.iter().map(|mark| (*mark).to_owned()).collect();
    let drawn = drawn(&painter, &wanted);
    Scene { painter, document, drawn }
}

impl Scene {
    fn piece(&self) -> (Object, Placement) {
        let placement = self.document.plates[0].placements[0].clone();
        (self.document.objects[&placement.object].clone(), placement)
    }

    fn pixel(&self, x: f64, z: f64) -> [f64; 2] {
        let (_, placement) = self.piece();
        let point = crate::scene::affine(&placement.transform).transform_point3(DVec3::new(x, 0.0, z));
        self.drawn.map.panels[0].camera.project(point).expect("in front of the camera").to_array()
    }

    fn ask(&self, painted: &Object, area: Area, action: BrushAction, only_on: &[u8]) -> Result<Brushed, BrushProblem> {
        let (object, placement) = self.piece();
        let only_on = only_on.iter().copied().map(ColorId).collect();
        let request = BrushRequest { view: self.drawn.id.clone(), object, placement, painted: painted.clone(), area, action, only_on };
        self.painter.brush(&request, &Control::default())
    }

    fn brush(&self, area: Area, action: BrushAction) -> (Object, Brushed) {
        let (object, _) = self.piece();
        let brushed = self.ask(&object, area, action, &[]).expect("painted");
        (with(&object, &brushed), brushed)
    }
}

fn with(object: &Object, brushed: &Brushed) -> Object {
    let mut object = object.clone();
    for (part, paint) in &brushed.parts {
        let part = &mut object.parts[*part];
        part.paint = Arc::new(PartPaint { color: paint.clone(), ..PartPaint::clone(&part.paint) });
    }
    object
}

fn color_in(corners: &Corners, nodes: &mut impl Iterator<Item = Node>, point: Vec3, found: &mut Option<u8>) {
    match nodes.next() {
        None => *found = found.or(Some(0)),
        Some(Node::Leaf(state)) => {
            if covers(corners, point) {
                *found = found.or(Some(state));
            }
        }
        Some(Node::Split { children, special_side }) => {
            for child in split(corners, children, special_side).iter().rev() {
                color_in(child, nodes, point, found);
            }
        }
    }
}

fn color_at(object: &Object, x: f64, y: f64, z: f64) -> u8 {
    let part = &object.parts[0];
    let point = Vec3::new(x as f32, y as f32, z as f32);
    for (index, triangle) in part.mesh.triangles.iter().enumerate() {
        let corners: Corners = triangle.map(|vertex| Vec3::from(part.mesh.vertices[vertex as usize]));
        let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize();
        if (point - corners[0]).dot(normal).abs() < 1e-3 && covers(&corners, point) {
            let mut found = None;
            color_in(&corners, &mut decode(part.paint.color.get(index)).expect("paint").nodes().iter().copied(), point, &mut found);
            return match found {
                Some(0) | None => object.color.0,
                Some(color) => color,
            };
        }
    }
    panic!("no surface at {x} {y} {z}");
}

fn compare(before: &Object, after: &Object, wanted: impl Fn(f64, f64, u8) -> Option<u8>) {
    for step in 0..6400 {
        let (x, z) = (f64::from(step % 80) * 0.5 + 0.23, f64::from(step / 80) * 0.5 + 0.19);
        let old = color_at(before, x, 0.0, z);
        if let Some(color) = wanted(x, z, old) {
            assert_eq!(color_at(after, x, 0.0, z), color, "at {x} {z}, before {old}");
        }
        if step % 7 == 0 {
            assert_eq!(color_at(after, x, 30.0, z), color_at(before, x, 30.0, z), "the back at {x} {z}");
        }
    }
}

#[test]
fn a_dot_is_round_and_has_the_size_asked() {
    let scene = scene(document(), "front", &[]);
    let (before, _) = scene.piece();
    for (x, z, size) in [(28.0, 10.0, 2.5), (9.3, 31.7, 6.0), (30.1, 30.2, 1.0)] {
        let area = Area::At { pixel: scene.pixel(x, z), millimeters: size };
        let (after, brushed) = scene.brush(area, dot(5));
        let painted: f64 = brushed.changed.iter().map(|(_, _, area)| area).sum();
        assert!((painted / (PI * size * size / 4.0) - 1.0).abs() < 0.04, "{size}: {painted}");
        compare(&before, &after, |own_x, own_z, old| {
            let distance = ((own_x - x).powi(2) + (own_z - z).powi(2)).sqrt();
            ((distance - size / 2.0).abs() > 0.12).then_some(if distance < size / 2.0 { 5 } else { old })
        });
    }
}

#[test]
fn a_spot_takes_the_color_around_it() {
    let scene = scene(document(), "front", &["spots"]);
    let (before, _) = scene.piece();
    let areas = [Area::Spots(vec![1]), Area::Touching(scene.pixel(17.0, 25.0))];
    for area in areas {
        let (after, brushed) = scene.brush(area.clone(), BrushAction::BlendIn);
        assert_eq!(brushed.changed.len(), 1);
        assert_eq!((brushed.changed[0].0, brushed.changed[0].1), (ColorId(2), ColorId(1)));
        assert!((brushed.changed[0].2 - 4.0).abs() < 1e-3);
        compare(&before, &after, |_, _, _| Some(1));
        assert_eq!(after.parts[0].paint.color.get(0), "", "untouched triangles keep their text, {area:?}");
    }
}

fn dot(color: u8) -> BrushAction {
    BrushAction::Stick { sticker: Sticker::Dot(ColorId(color)), wide: None, partner: Partner::Find }
}

#[test]
fn an_area_under_a_point_ends_at_the_color() {
    let scene = scene(document(), "front", &[]);
    let (before, _) = scene.piece();
    let (after, _) = scene.brush(Area::Touching(scene.pixel(5.0, 5.0)), BrushAction::Color(ColorId(3)));
    compare(&before, &after, |_, _, old| Some(if old == 1 { 3 } else { old }));
}

#[test]
fn numbered_parts_cover_the_piece_and_stay_the_same_after_painting() {
    let painter = painter();
    let mut wanted = request(object(), &["front", "back"]);
    wanted.parts = Some(6);
    let same = wanted.document.clone();
    let shown = drawn(&painter, &wanted);
    let parts = &shown.map.legend.parts;
    let total: f64 = parts.iter().map(|part| part.square_millimeters).sum();
    assert!((total - 2.0 * (40.0 * 40.0 + 2.0 * 40.0 * 30.0)).abs() < 1.0, "{total}");
    assert!(parts.iter().map(|part| part.number).eq(1..=parts.len()));
    let scene = Scene { painter, document: same, drawn: shown };
    let (object, _) = scene.piece();
    let brushed = scene.ask(&object, Area::Parts(vec![1]), BrushAction::Color(ColorId(5)), &[]).expect("painted");
    let first = &scene.drawn.map.legend.parts[0];
    assert!((brushed.changed.iter().map(|(_, _, area)| area).sum::<f64>() - first.square_millimeters).abs() < 0.5);
    let painted = with(&object, &brushed);
    let (_, placement) = scene.piece();
    let next = BrushRequest { view: scene.drawn.id.clone(), object: painted.clone(), placement, painted, area: Area::Parts(vec![2]), action: BrushAction::Color(ColorId(4)), only_on: Vec::new() };
    let next = scene.painter.brush(&next, &Control::default()).expect("the shape is the same");
    assert!(next.changed.iter().all(|(from, to, _)| *from != ColorId(5) && *to == ColorId(4)), "{:?}", next.changed);
    let wrong = scene.ask(&object, Area::Parts(vec![99]), BrushAction::Erase, &[]).err();
    assert_eq!(wrong, Some(BrushProblem::NoSuchPart(99)));
}

#[test]
fn a_rough_line_fills_to_the_edges_of_the_box() {
    let scene = scene(document(), "front", &[]);
    let (before, _) = scene.piece();
    let points = vec![scene.pixel(6.0, 8.0), scene.pixel(30.0, 12.0), scene.pixel(12.0, 34.0)];
    let (after, brushed) = scene.brush(Area::Line { points, millimeters: 4.0 }, BrushAction::Color(ColorId(5)));
    assert_eq!(color_at(&after, 12.0, 0.0, 33.0), 5);
    assert_eq!(color_at(&after, 30.0, 0.0, 12.0), 5);
    assert_eq!(color_at(&before, 12.0, 30.0, 33.0), color_at(&after, 12.0, 30.0, 33.0), "the back stays");
    assert!(!brushed.changed.is_empty());
}

#[test]
fn eyes_need_symmetry_or_a_second_point() {
    let scene = scene(document(), "front", &[]);
    let (object, _) = scene.piece();
    let colors = EyeColors { pupil: ColorId(4), white: Some(ColorId(2)), iris: None, highlight: None };
    let eyes = |partner| BrushAction::Stick { sticker: Sticker::Eyes(colors), wide: None, partner };
    let at = || Area::At { pixel: scene.pixel(10.0, 10.0), millimeters: 5.0 };
    let both = scene.ask(&object, at(), eyes(Partner::At(scene.pixel(30.0, 10.0))), &[]).expect("both eyes");
    let after = with(&object, &both);
    assert_eq!((color_at(&after, 10.0, 0.0, 10.0), color_at(&after, 30.0, 0.0, 10.0)), (4, 4));
    let alone = scene.ask(&object, at(), eyes(Partner::Alone), &[]).expect("one eye");
    let after = with(&object, &alone);
    assert_eq!((color_at(&after, 10.0, 0.0, 10.0), color_at(&after, 30.0, 0.0, 10.0)), (4, 1));
    let tiny = BrushAction::Stick { sticker: Sticker::Eyes(colors), wide: None, partner: Partner::Alone };
    let tiny = scene.ask(&object, Area::At { pixel: scene.pixel(10.0, 10.0), millimeters: 1.2 }, tiny, &[]).expect("a small eye");
    assert_eq!(tiny.notes, [BrushNote::TooSmall { white: true, iris: false }]);
}

#[test]
fn a_copy_is_the_mirror_image_at_the_same_size() {
    let first = scene(document(), "front", &[]);
    let (object, _) = first.piece();
    let mut painted = object.clone();
    for (x, z, size, color) in [(10.0, 12.0, 3.0, 3), (10.6, 12.3, 1.2, 4)] {
        let area = Area::At { pixel: first.pixel(x, z), millimeters: size };
        let brushed = first.ask(&painted, area, dot(color), &[]).expect("painted");
        painted = with(&painted, &brushed);
    }
    let mut changed = document();
    changed.objects.insert(painted.id.clone(), painted.clone());
    let second = scene(changed, "front", &[]);
    let area = Area::At { pixel: second.pixel(30.0, 12.0), millimeters: 3.4 };
    let (after, _) = second.brush(area, BrushAction::Copy { from: second.pixel(10.0, 12.0), mirrored: true });
    let mut different = 0;
    for step in 0..3600 {
        let (across, up) = (f64::from(step % 60) * 0.06 - 1.8, f64::from(step / 60) * 0.06 - 1.8);
        let own = color_at(&after, 30.0 - across, 0.0, 12.0 + up);
        different += usize::from(own != color_at(&after, 10.0 + across, 0.0, 12.0 + up));
        if across.hypot(up) > 1.85 {
            assert_eq!(own, 1);
        }
    }
    assert!(different < 110, "{different} of 3600");
    assert_eq!((color_at(&after, 29.4, 0.0, 12.3), color_at(&after, 31.0, 0.0, 12.3)), (4, 3));
}

#[test]
fn only_the_asked_colors_change() {
    let scene = scene(document(), "front", &[]);
    let (object, _) = scene.piece();
    let brushed = scene.ask(&object, Area::Line { points: vec![scene.pixel(6.0, 25.0), scene.pixel(34.0, 25.0)], millimeters: 6.0 }, BrushAction::Color(ColorId(6)), &[2]).expect("painted");
    let after = with(&object, &brushed);
    compare(&object, &after, |_, _, old| Some(if old == 2 { 6 } else { old }));
}

#[test]
fn a_changed_piece_needs_a_new_picture() {
    let scene = scene(document(), "front", &[]);
    let (object, placement) = scene.piece();
    let area = || Area::Touching(scene.pixel(20.0, 10.0));
    let send = |view: &str, object: &Object, placement: &Placement| {
        let request = BrushRequest {
            view: view.to_owned(),
            object: object.clone(),
            placement: placement.clone(),
            painted: object.clone(),
            area: area(),
            action: BrushAction::Color(ColorId(2)),
            only_on: Vec::new(),
        };
        scene.painter.brush(&request, &Control::default()).err()
    };
    let (painted, _) = scene.brush(area(), BrushAction::Color(ColorId(2)));
    let mut larger = placement.clone();
    larger.transform.0[0] = 2.0;
    let mut moved = placement.clone();
    moved.transform.0[9] += 12.0;
    let id = &scene.drawn.id;
    assert_eq!(send(id, &object, &placement), None);
    assert_eq!(send(id, &object, &moved), None);
    assert_eq!(send(id, &painted, &placement), Some(BrushProblem::PieceChanged));
    assert_eq!(send(id, &object, &larger), Some(BrushProblem::PieceChanged));
    assert_eq!(send("v999", &object, &placement), Some(BrushProblem::ViewNotFound));
}

#[test]
fn wrong_places_are_refused() {
    let scene = scene(document(), "front", &["spots"]);
    let (object, _) = scene.piece();
    let problem = |area: Area, action: BrushAction| scene.ask(&object, area, action, &[]).err();
    let color = || BrushAction::Color(ColorId(2));
    assert_eq!(problem(Area::At { pixel: [2.0, 2.0], millimeters: 2.0 }, dot(2)), Some(BrushProblem::NothingThere));
    assert_eq!(problem(Area::At { pixel: [f64::NAN, 1e12], millimeters: 2.0 }, dot(2)), Some(BrushProblem::NothingThere));
    assert_eq!(problem(Area::Spots(vec![9]), color()), Some(BrushProblem::NoSuchSpot(9)));
    assert_eq!(problem(Area::Parts(vec![1]), color()), Some(BrushProblem::NoPartsShown));
    assert_eq!(problem(Area::Line { points: vec![[1.0, 1.0], [3.0, 3.0]], millimeters: 2.0 }, color()), Some(BrushProblem::NothingThere));
    assert_eq!(problem(Area::At { pixel: scene.pixel(10.0, 10.0), millimeters: 2.0 }, color()), Some(BrushProblem::WrongArea));
}

#[test]
fn a_thin_rim_of_the_old_color_beside_a_new_line_is_painted_and_told() {
    let scene = scene(document(), "front", &[]);
    let (object, placement) = scene.piece();
    let line = |millimeters: f64| Area::Line { points: vec![scene.pixel(8.0, 15.0), scene.pixel(32.0, 15.0)], millimeters };
    let wide = with(&object, &scene.ask(&object, line(9.0), BrushAction::Color(ColorId(5)), &[]).expect("a wide line"));
    let request = BrushRequest { view: scene.drawn.id.clone(), object: wide.clone(), placement, painted: wide, area: line(8.0), action: BrushAction::Color(ColorId(4)), only_on: Vec::new() };
    let narrow = scene.painter.brush(&request, &Control::default()).expect("a narrower line");
    let taken = narrow.notes.iter().find_map(|note| match note {
        slicer_mcp::BrushNote::TakenAlong { square_millimeters, .. } => Some(*square_millimeters),
        _ => None,
    });
    assert!(taken.is_some_and(|area| area > 0.2 && area < 60.0), "{:?}", narrow.notes);
}
