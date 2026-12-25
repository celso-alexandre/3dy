use std::sync::Arc;

use slicer_model::{Mesh, ObjectId, Part, PartId, PartKind, PartPaint, Transform};

use super::*;

fn mushroom() -> Object {
    let ring = |z: f32, half: f32| [[-half, -half, z], [half, -half, z], [half, half, z], [-half, half, z]];
    let vertices = [ring(0.0, 5.0), ring(30.0, 5.0), ring(32.0, 20.0), ring(50.0, 20.0)].concat();
    let mut triangles = vec![[0, 2, 1], [0, 3, 2], [12, 13, 14], [12, 14, 15]];
    for level in 0..3u32 {
        for side in 0..4u32 {
            let (a, b) = (level * 4 + side, level * 4 + (side + 1) % 4);
            triangles.extend([[a, b, b + 4], [a, b + 4, a + 4]]);
        }
    }
    let part = Part {
        id: PartId("t".into()),
        name: String::new(),
        kind: PartKind::Normal,
        mesh: Arc::new(Mesh { vertices, triangles }),
        paint: Arc::new(PartPaint::default()),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    let color = slicer_model::ColorId(1);
    Object { id: ObjectId("o".into()), name: String::new(), color, parts: vec![part], overrides: Settings::new(), reserved_colors: Default::default(), source: None }
}

#[test]
fn a_brim_goes_around_the_foot_and_not_around_the_hat() {
    let seen = Outlines.object(&mushroom(), &linear(&Transform::IDENTITY)).expect("seen");
    assert!((seen.outline.right() - 20.0).abs() < 0.01 && (seen.foot.right() - 5.0).abs() < 0.01);
    assert!(seen.needs_support());
    let with_brim = seen.outline.join(&seen.foot.grown(8.0));
    assert!((with_brim.right() - 20.0).abs() < 0.01);
}

fn with_supports(at: [f64; 2], foot: &str) -> (Document, Vec<Machine>) {
    let mut document = crate::overlap::tests::plate_with(vec![(vec![crate::overlap::tests::block([10.0; 3], [0.0; 3])], at)]);
    let id = document.plates[0].placements[0].object.clone();
    document.objects.insert(id.clone(), Object { id, color: slicer_model::ColorId(1), ..mushroom() });
    let one = |text: &str| SettingValue::One(text.to_owned());
    let changes = [("enable_support", "1"), ("raft_first_layer_expansion", foot)];
    let settings = &mut document.plates[0].settings;
    settings.process.changes.extend(changes.map(|(key, value)| (key.to_owned(), one(value))));
    settings.printer.changes.insert("printable_area".to_owned(), one("0x0,260x0,260x260,0x260"));
    (document, Vec::new())
}

fn nearest_edge(document: &Document, positions: &[MemberPositions]) -> f64 {
    let object = document.objects.values().next().expect("the piece");
    let away = |transform: &Transform| {
        let outline = Outlines.object(object, &linear(transform)).expect("seen").outline.moved([transform.0[9], transform.0[10]]);
        [-outline.left(), -outline.front(), 260.0 - outline.right(), 260.0 - outline.back()].into_iter().fold(f64::INFINITY, f64::min)
    };
    positions.iter().flat_map(|own| &own.transforms).map(away).fold(f64::INFINITY, f64::min)
}

#[test]
fn a_new_copy_leaves_room_for_the_foot_of_its_supports() {
    for (foot, least) in [("2", 11.9), ("5", 14.9)] {
        let (document, machines) = with_supports([60.0, 60.0], foot);
        let object = document.plates[0].placements[0].object.clone();
        let positions = |placements| {
            let missing = [MissingPlacements { object: object.clone(), plate: None, placements }];
            make_room(&document, &machines, &missing, None, 0.0).expect("room").1
        };
        let one = nearest_edge(&document, &positions(1));
        assert!(one >= least + 9.9, "{foot}: {one}");
        let many = nearest_edge(&document, &positions(14));
        assert!(many >= least, "{foot}: {many}");
    }
}

#[test]
fn a_color_used_only_by_supports_or_at_a_layer_makes_a_tower() {
    let (mut document, _) = with_supports([60.0, 60.0], "5");
    let one = |text: &str| SettingValue::One(text.to_owned());
    let changes = [("enable_prime_tower", "1"), ("prime_tower_width", "35")];
    document.plates[0].settings.process.changes.extend(changes.map(|(key, value)| (key.to_owned(), one(value))));
    document.plates[0].placements[0].color_map = [(slicer_model::ColorId(1), slicer_model::SlotIndex(0))].into();
    let has_tower = |document: &Document| towers(document, &document.plates[0]).is_some();
    assert!(!has_tower(&document));
    let mut by_support = document.clone();
    by_support.plates[0].settings.process.changes.insert("support_interface_filament".to_owned(), one("2"));
    assert!(has_tower(&by_support));
    by_support.plates[0].settings.process.changes.insert("enable_support".to_owned(), one("0"));
    assert!(!has_tower(&by_support));
    let mut at_a_layer = document.clone();
    at_a_layer.plates[0].reserved_slots = [slicer_model::SlotIndex(1)].into();
    assert!(has_tower(&at_a_layer));
}

#[test]
fn supports_that_may_leave_the_bed_are_told_with_a_way_back() {
    let (document, machines) = with_supports([130.0, 130.0], "5");
    let plate = document.plates[0].id.clone();
    assert_eq!(crate::supports_beyond(&document, &machines, &plate), Vec::new());
    assert_eq!(crate::bring_supports_in(&document, &machines, &plate), None);
    let (near, machines) = with_supports([25.0, 130.0], "5");
    let [beyond] = &crate::supports_beyond(&near, &machines, &plate)[..] else { panic!("one piece") };
    assert!((beyond.farthest() - 8.5).abs() < 0.1 && beyond.over[1..] == [0.0; 3], "{beyond:?}");
    let command = crate::bring_supports_in(&near, &machines, &plate).expect("there is room");
    let mut editor = slicer_editor::Editor::new(near.clone());
    editor.run(slicer_editor::Batch::new(slicer_editor::Origin::Person, "", vec![command])).expect("moved");
    assert_eq!(crate::supports_beyond(editor.document(), &machines, &plate), Vec::new());
    let mut without = near;
    without.plates[0].settings.process.changes.insert("enable_support".to_owned(), SettingValue::One("0".to_owned()));
    assert_eq!(crate::supports_beyond(&without, &machines, &plate), Vec::new());
}
