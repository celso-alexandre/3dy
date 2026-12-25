use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock};

use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{Color, ColorId, Document, Machine, Mesh, PartKind, PlacementId, SlotIndex};
use slicer_package::paint;
use slicer_profiles::{Catalog, Target};

use crate::build::{Imported, Options, from_bytes};
use crate::vector::{Point, area_vector, cross, dot, length};
use crate::*;

static CATALOG: LazyLock<Option<Catalog>> = LazyLock::new(|| Catalog::installed().ok().filter(|catalog| !catalog.targets.is_empty()));

fn printer() -> Option<(&'static Target, Vec<Machine>)> {
    let catalog = CATALOG.as_ref()?;
    Some((&catalog.targets[0], catalog.machines()))
}

fn block(size: Point, at: Point) -> Vec<[Point; 3]> {
    let corner = |corner: usize| -> Point { std::array::from_fn(|axis| at[axis] + if corner >> axis & 1 == 1 { size[axis] } else { 0.0 }) };
    let faces = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    faces.iter().flat_map(|[a, b, c, d]| [[*a, *b, *c], [*a, *c, *d]]).map(|triangle| triangle.map(corner)).collect()
}

fn binary(triangles: &[[Point; 3]]) -> Vec<u8> {
    let mut bytes = vec![0; 80];
    bytes.extend((triangles.len() as u32).to_le_bytes());
    for corners in triangles {
        bytes.extend([0; 12]);
        corners.iter().flatten().for_each(|value| bytes.extend((*value as f32).to_le_bytes()));
        bytes.extend([0; 2]);
    }
    bytes
}

fn no_files(_: &str) -> Option<Vec<u8>> {
    None
}

fn import(kind: Kind, bytes: &[u8]) -> Option<Result<Imported, ImportError>> {
    let (target, machines) = printer()?;
    Some(from_bytes("piece", kind, bytes, &no_files, &Options::new(target, &machines)))
}

fn volume(mesh: &Mesh) -> f64 {
    let at = |vertex: u32| mesh.vertices[vertex as usize].map(f64::from);
    mesh.triangles.iter().map(|[a, b, c]| dot(at(*a), cross(at(*b), at(*c))) / 6.0).sum()
}

fn open_edges(mesh: &Mesh) -> usize {
    let mut edges: BTreeMap<[[u32; 3]; 2], i32> = BTreeMap::new();
    let key = |vertex: u32| mesh.vertices[vertex as usize].map(|value| (value + 0.0).to_bits());
    for triangle in &mesh.triangles {
        for side in 0..3 {
            let (a, b) = (key(triangle[side]), key(triangle[(side + 1) % 3]));
            if a != b {
                *edges.entry([a.min(b), a.max(b)]).or_default() += if a < b { 1 } else { -1 };
            }
        }
    }
    edges.values().filter(|count| **count != 0).count()
}

fn run(document: &Document, commands: Vec<slicer_editor::Command>, machines: &[Machine]) -> Editor {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    let before = editor.document().clone();
    editor.run(Batch::new(Origin::Person, "step", commands)).unwrap_or_else(|error| panic!("{error:?}"));
    let after = editor.document().clone();
    editor.undo(Origin::Person).expect("undone");
    assert!(*editor.document() == before);
    editor.redo(Origin::Person).expect("redone");
    assert!(*editor.document() == after);
    editor
}

fn painted_area(mesh: &Mesh, color: &slicer_model::Paint, wanted: u8) -> f64 {
    let sampler = slicer_paint::canvas::Sampler::new(color);
    let mut sum = 0.0;
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        let corners = triangle.map(|vertex| mesh.vertices[vertex as usize].map(f64::from));
        let steps = 12;
        let mut hits = 0;
        let mut all = 0;
        for a in 0..steps {
            for b in 0..steps - a {
                let shares = [(a as f32 + 0.33) / steps as f32, (b as f32 + 0.33) / steps as f32];
                hits += usize::from(sampler.color(color, index, [shares[0], shares[1], 1.0 - shares[0] - shares[1]]) == wanted);
                all += 1;
            }
        }
        sum += length(area_vector(corners)) * hits as f64 / all as f64;
    }
    sum
}

#[test]
fn both_kinds_of_stl_give_the_same_centered_piece() {
    let triangles = block([30.0, 20.0, 10.0], [500.0, -40.0, 7.0]);
    let mut text = "solid thing\n".to_owned();
    for corners in &triangles {
        text.push_str(" facet normal 0 0 0\n  outer loop\n");
        corners.iter().for_each(|[x, y, z]| text.push_str(&format!("   vertex {x:e} {y} {z}\n")));
        text.push_str("  endloop\n endfacet\n");
    }
    text.push_str("endsolid thing\n");
    let Some(first) = import(Kind::Stl, &binary(&triangles)) else { return };
    let (first, second) = (first.unwrap(), import(Kind::Stl, text.as_bytes()).unwrap().unwrap());
    for Imported { document, report } in [&first, &second] {
        assert_eq!((report.units, report.triangles, report.was_turned, report.fits_the_bed), (Units::Millimeters, 12, false, true));
        assert_eq!((report.repairs.open_holes, report.repairs.shells, report.colors), (0, 1, 1));
        let mesh = &document.objects.values().next().unwrap().parts[0].mesh;
        assert_eq!((mesh.vertices.len(), mesh.vertices[0][2]), (8, 0.0));
        let plate = &document.plates[0];
        assert_eq!(plate.placements[0].transform.0[9] * 2.0, f64::from(printer().unwrap().0.machine.bed[0]));
        assert_eq!(plate.machine.as_ref(), Some(&printer().unwrap().0.machine.id));
        assert!(document.profiles.values().all(|profile| !profile.name.is_empty()) && !plate.plate_label_is_text());
    }
}

trait PlateText {
    fn plate_label_is_text(&self) -> bool;
}

impl PlateText for slicer_model::Plate {
    fn plate_label_is_text(&self) -> bool {
        !self.label.is_empty()
    }
}

#[test]
fn the_new_project_is_the_printers_normal_one() {
    let Some((target, _)) = printer() else { return };
    let document = import(Kind::Stl, &binary(&block([30.0, 20.0, 10.0], [0.0; 3]))).unwrap().unwrap().document;
    let settings = &document.plates[0].settings;
    assert_eq!(settings.printer.profile, target.printer.installed.id);
    assert_eq!(settings.process.profile, target.printer.normal_process().id);
    assert_eq!(settings.palette[0].filament.profile, target.printer.normal_filament().id);
    for (key, value) in &target.printer.house_rules {
        let own = slicer_editor::effective(&document.profiles, &settings.process, key);
        assert_eq!(own.map(scene::first), Some(scene::first(value)), "{key}");
    }
    assert!(settings.printer.changes.is_empty() && settings.palette[0].feeder_place.is_some());
}

#[test]
fn vertex_colors_become_paint_with_a_smooth_border() {
    let mut text = String::new();
    let side = 41;
    for index in 0..side * side {
        let (x, y) = (index % side, index / side);
        let color = if (x as f64 - 20.0).hypot(y as f64 - 20.0) < 10.0 { "0.9 0.1 0.1" } else { "0.95 0.8 0.7" };
        text.push_str(&format!("v {} {} {} {color}\n", x, y, if x % 40 == 0 || y % 40 == 0 { 0.0 } else { 5.0 }));
    }
    for index in (0..side * (side - 1)).filter(|index| index % side != side - 1) {
        text.push_str(&format!("f {0} {1} {2} {3}\n", index + 1, index + 2, index + side + 2, index + side + 1));
    }
    let Some(found) = import(Kind::Obj, text.as_bytes()) else { return };
    let Imported { document, report } = found.unwrap();
    assert_eq!((report.colors, report.colors_found, report.repairs.closed_holes), (2, 2, 1), "{report:?}");
    let object = document.objects.values().next().unwrap();
    let area = painted_area(&object.parts[0].mesh, &object.parts[0].paint.color, 2);
    assert!((area - 314.0).abs() < 25.0, "{area}");
    let palette: Vec<Color> = document.plates[0].settings.palette.iter().map(|slot| slot.color).collect();
    assert_eq!(palette, [Color { red: 242, green: 204, blue: 179, alpha: 255 }, Color { red: 230, green: 26, blue: 26, alpha: 255 }]);
    assert_eq!(document.plates[0].placements[0].color_map, BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(2), SlotIndex(1))]));
}

fn png(width: u32, height: u32, color: impl Fn(u32, u32) -> [u8; 3]) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> = (0..height).flat_map(|y| (0..width).flat_map(|x| color(x, y)).collect::<Vec<_>>()).collect();
    encoder.write_header().unwrap().write_image_data(&pixels).unwrap();
    bytes
}

#[test]
fn a_texture_becomes_paint_on_two_large_triangles() {
    let Some((target, machines)) = printer() else { return };
    let picture = png(256, 256, |x, y| {
        let noise = ((x * 31 + y * 17) % 9) as u8;
        if (f64::from(x) - 128.0).hypot(f64::from(y) - 64.0) < 40.0 { [20 + noise, 30, 120] } else { [230, 180 + noise, 60] }
    });
    let jpeg = include_bytes!("samples/look.jpg").to_vec();
    for picture in [picture, jpeg] {
        paints_a_dot(target, &machines, &picture);
    }
}

fn paints_a_dot(target: &'static Target, machines: &[Machine], picture: &[u8]) {
    let files = |name: &str| match name {
        "look.mtl" => Some(b"newmtl skin\nKd 1 1 1\nmap_Kd -s 1 1 1 look.png\n".to_vec()),
        "look.png" => Some(picture.to_vec()),
        _ => None,
    };
    let text = "mtllib look.mtl\nv 0 0 0\nv 40 0 0\nv 40 40 0\nv 0 40 0\nv 20 20 -9\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl skin\nf 1/1 2/2 3/3 4/4\nf 2/2 1/1 5/2\nf 3/3 2/2 5/2\nf 4/4 3/3 5/2\nf 1/1 4/4 5/2\n";
    let options = Options { keeps_side: true, ..Options::new(target, machines) };
    let Imported { document, report } = from_bytes("x", Kind::Obj, text.as_bytes(), &files, &options).unwrap();
    assert_eq!((report.colors, report.notes.len()), (2, 0), "{:?}", document.plates[0].settings.palette.iter().map(|slot| slot.color).collect::<Vec<_>>());
    let part = &document.objects.values().next().unwrap().parts[0];
    let top = Mesh { vertices: part.mesh.vertices.clone(), triangles: part.mesh.triangles[..2].to_vec() };
    let area = painted_area(&top, &part.paint.color, 2);
    let wanted = std::f64::consts::PI * (40.0 * 40.0 / 256.0f64).powi(2);
    assert!((area - wanted).abs() < wanted * 0.08, "{area} {wanted}");
}

#[test]
fn units_and_strange_objs_are_understood() {
    let cube = "v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 0 0 1\nv 1 0 1\nv 1 1 1\nv 0 1 1\nf -5 -6 -7 -8\nf 5 6 7 8\nf 1 2 6 5\nf 2 3 7 6\nf 3 4 8 7\nf 4 1 5 \\\n8\nf 1 2\nf 1 2 99\n";
    let Some(found) = import(Kind::Obj, cube.as_bytes()) else { return };
    let report = found.unwrap().report;
    assert_eq!((report.units, report.size.map(f64::round)), (Units::NoUnit { height: 60.0 }, [60.0; 3]));
    assert_eq!((report.triangles, report.notes), (12, vec![Note::InvalidTriangles { count: 2 }]));
    let inches = import(Kind::Stl, &binary(&block([1.0, 2.0, 0.5], [0.0; 3]))).unwrap().unwrap().report;
    assert_eq!((inches.units, inches.size.map(|side| (side * 10.0).round())), (Units::Inches, [254.0, 508.0, 127.0]));
}

#[test]
fn a_figure_drawn_with_y_up_is_put_on_its_feet() {
    let mut triangles = block([20.0, 90.0, 15.0], [0.0, 5.0, 0.0]);
    triangles.extend(block([40.0, 5.0, 40.0], [-10.0, 0.0, -12.0]));
    triangles.extend(block([6.0, 6.0, 30.0], [7.0, 60.0, 15.0]));
    let mut text = String::new();
    triangles.iter().flatten().for_each(|[x, y, z]| text.push_str(&format!("v {x} {y} {z}\n")));
    (0..triangles.len()).for_each(|index| text.push_str(&format!("f {} {} {}\n", index * 3 + 1, index * 3 + 2, index * 3 + 3)));
    let Some(found) = import(Kind::Obj, text.as_bytes()) else { return };
    let report = found.unwrap().report;
    assert!(report.was_turned && (report.size[2] - 95.0).abs() < 1e-6, "{report:?}");
}

#[test]
fn broken_files_give_errors_not_panics() {
    if printer().is_none() {
        return;
    }
    let good = binary(&block([30.0, 20.0, 10.0], [0.0; 3]));
    let obj = b"v 0 0 0 1 0 0\nv 30 0 0 0 1 0\nv 0 30 0 0 0 1\nv 0 0 30 1 1 1\nf 1 2 3\nf 1 4 2\nf 2 4 3\nf 3 4 1\n".to_vec();
    let mut state = 0x1234_5678_9ABC_DEF1u64;
    let mut random = |most: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % most.max(1) as u64) as usize
    };
    for round in 0..1500 {
        let (kind, source) = if round % 2 == 0 { (Kind::Stl, &good) } else { (Kind::Obj, &obj) };
        let mut bytes = source.clone();
        for _ in 0..1 + random(6) {
            match random(4) {
                0 => bytes.truncate(random(bytes.len())),
                1 if !bytes.is_empty() => {
                    let at = random(bytes.len());
                    bytes[at] = random(256) as u8;
                }
                2 if !bytes.is_empty() => {
                    let (from, to) = (random(bytes.len()), random(bytes.len()));
                    bytes.copy_within(from.min(to)..from.max(to), 0);
                }
                _ => bytes.extend_from_slice(["\nf 1 1 1\n", "\nv nan inf 1e999\n", "\nf 1 2 3 4 1 2 3\n", "\nusemtl a\n", "\nvt\n"][random(5)].as_bytes()),
            }
        }
        if let Ok(found) = import(kind, &bytes).unwrap() {
            let mesh = &found.document.objects.values().next().unwrap().parts[0].mesh;
            assert!(mesh.vertices.iter().flatten().all(|value| value.is_finite()));
        }
    }
    assert_eq!(import(Kind::Stl, b"").unwrap().err(), Some(ImportError::NotThisKind));
    assert_eq!(import(Kind::Obj, b"hello").unwrap().err(), Some(ImportError::NotThisKind));
    let mut promised = good.clone();
    promised[80..84].copy_from_slice(&u32::MAX.to_le_bytes());
    assert_eq!(import(Kind::Stl, &promised).unwrap().err(), Some(ImportError::NotThisKind));
}

fn colored_block() -> Option<Document> {
    let mut document = import(Kind::Stl, &binary(&block([40.0, 30.0, 20.0], [0.0; 3])))?.unwrap().document;
    let object = document.objects.values_mut().next().unwrap();
    let part = &mut object.parts[0];
    let mesh = part.mesh.clone();
    let mut layer = slicer_model::PartPaint::default();
    for (index, triangle) in mesh.triangles.iter().enumerate() {
        let corners = triangle.map(|vertex| mesh.vertices[vertex as usize].map(f64::from));
        let text = slicer_paint::canvas::tree(5, |shares| {
            let height: f64 = (0..3).map(|corner| corners[corner][2] * f64::from(shares[corner])).sum();
            if height > 8.0 { 2 } else { 0 }
        });
        layer.color.set(index, &text);
    }
    part.paint = Arc::new(layer);
    let plate = &mut document.plates[0];
    let mut slot = plate.settings.palette[0].clone();
    slot.color = Color { red: 200, green: 0, blue: 0, alpha: 255 };
    slot.feeder_place = Some(1);
    plate.settings.palette.push(slot);
    plate.settings.purge.volumes = vec![vec!["0".into(), "300".into()], vec!["300".into(), "0".into()]];
    plate.placements[0].color_map.insert(ColorId(2), SlotIndex(1));
    let mut copy = plate.placements[0].clone();
    copy.id = PlacementId("s2".into());
    copy.transform.0[9] += 60.0;
    plate.placements.push(copy);
    Some(document)
}

fn cutting(point: Point, normal: Point, pins: Option<Pins>) -> Cutting {
    Cutting { plane: Plane { point, normal }, pins, lay: None, names: ["Lower", "Upper", "Pin"].map(str::to_owned), new_plate: "Rest".to_owned() }
}

#[test]
fn a_cut_keeps_volume_paint_copies_and_one_undo_step() {
    let Some(document) = colored_block() else { return };
    let (_, machines) = printer().unwrap();
    let piece = document.plates[0].placements[0].id.clone();
    let before = document.objects.values().next().unwrap().parts[0].clone();
    for (normal, height) in [([0.0, 0.0, 1.0], 12.0), ([0.3, 0.2, 0.9], 10.0), ([0.0, 0.0, -1.0], 5.0), ([1.0, 0.0, 0.0], 10.0)] {
        let at = [document.plates[0].placements[0].transform.0[9], document.plates[0].placements[0].transform.0[10], height];
        let found = cut(&document, &piece, &cutting(at, normal, None), &machines).unwrap();
        assert_eq!((found.report.copies, found.report.open_contours), (2, 0));
        let parts = found.halves.each_ref().map(|half| &half.parts[0]);
        assert!((parts[0].mesh.triangles.len() + parts[1].mesh.triangles.len()) > 12);
        assert!((volume(&parts[0].mesh) + volume(&parts[1].mesh) - 24_000.0).abs() < 0.5);
        parts.iter().for_each(|part| assert_eq!(open_edges(&part.mesh), 0));
        let red: f64 = parts.iter().map(|part| painted_area(&part.mesh, &part.paint.color, 2)).sum();
        let wanted = painted_area(&before.mesh, &before.paint.color, 2);
        assert!((red - wanted).abs() < wanted * 0.03, "{red} {wanted}");
        let editor = run(&document, found.commands, &machines);
        let after = editor.document();
        assert_eq!((after.objects.len(), after.plates[0].placements.len(), after.plates.len()), (2, 4, 1));
        assert_eq!((after.units.len(), after.units.values().next().unwrap().count), (1, 2));
        for placement in &after.plates[0].placements {
            let object = &after.objects[&placement.object];
            let low = object.parts[0].mesh.vertices.iter().map(|vertex| crate::flat::placed(*vertex, &placement.transform)[2]).fold(f64::INFINITY, f64::min);
            assert!(low.abs() < 1e-3, "{low}");
            assert!(placement.color_map.len() <= 2);
        }
    }
    let above = cut(&document, &piece, &cutting([0.0, 0.0, 90.0], [0.0, 0.0, 1.0], None), &machines);
    assert_eq!(above.err(), Some(CutProblem::Misses));
}

#[test]
fn pins_fit_inside_and_come_with_their_holes() {
    let Some(document) = colored_block() else { return };
    let (_, machines) = printer().unwrap();
    let piece = document.plates[0].placements[0].id.clone();
    let pins = Some(Pins { count: 2, diameter: None });
    let found = cut(&document, &piece, &cutting([0.0, 0.0, 10.0], [0.0, 0.0, 1.0], pins), &machines).unwrap();
    let report = &found.report;
    assert!(report.pins == 2 && (3.0..=8.0).contains(&report.pin_diameter) && report.pin_length > 4.0, "{report:?}");
    for half in &found.halves {
        let holes: Vec<_> = half.parts.iter().filter(|part| part.kind == PartKind::Negative).collect();
        assert_eq!(holes.len(), 2);
        for hole in holes {
            assert!(volume(&hole.mesh) > 0.0 && open_edges(&hole.mesh) == 0);
            for [x, y, z] in &hole.mesh.vertices {
                assert!(x.abs() < 19.1 && y.abs() < 14.1 && *z > 0.9 && *z < 19.1, "{x} {y} {z}");
            }
        }
    }
    let editor = run(&document, found.commands, &machines);
    let after = editor.document();
    assert_eq!((after.objects.len(), after.plates[0].placements.len(), after.units.len()), (3, 8, 1));
}

#[test]
fn a_clicked_face_goes_down_for_every_copy() {
    let Some(document) = colored_block() else { return };
    let (_, machines) = printer().unwrap();
    let piece = document.plates[0].placements[1].id.clone();
    let mesh = document.objects.values().next().unwrap().parts[0].mesh.clone();
    for triangle in 0..mesh.triangles.len() {
        let command = lay_flat(&document, &piece, 0, triangle, 2.0).unwrap();
        let editor = run_or_same(&document, command, &machines);
        for placement in &editor.document().plates[0].placements {
            let heights = mesh.triangles[triangle].map(|vertex| crate::flat::placed(mesh.vertices[vertex as usize], &placement.transform)[2]);
            assert!(heights.iter().all(|height| height.abs() < 1e-4), "{triangle} {heights:?}");
        }
    }
    let (_, side) = best_side(&document, &piece).unwrap();
    assert!((side.height - 20.0).abs() < 1e-6);
}

fn run_all(document: &Document, commands: Vec<slicer_editor::Command>, machines: &[Machine]) -> Editor {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.run(Batch::new(Origin::Person, "join", commands)).unwrap();
    editor
}

fn run_or_same(document: &Document, command: slicer_editor::Command, machines: &[Machine]) -> Editor {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.run(Batch::new(Origin::Person, "flat", vec![command])).unwrap();
    editor
}

#[test]
fn joining_shares_equal_colors_and_keeps_settings() {
    let Some(document) = colored_block() else { return };
    let (target, machines) = printer().unwrap();
    let mut other = document.clone();
    let settings = &mut other.plates[0].settings;
    settings.palette[1].color = Color { red: 0, green: 0, blue: 200, alpha: 255 };
    settings.process.changes.insert("sparse_infill_density".into(), slicer_model::SettingValue::One("37%".into()));
    settings.process.changes.insert("layer_height".into(), slicer_model::SettingValue::One("0.12".into()));
    let plate = document.plates[0].id.clone();
    let found = join(&document, &other, &Into::Plate(plate.clone()), Some(target), &machines).unwrap();
    let carried = &found.carried;
    assert_eq!((carried.pieces, carried.colors_added, carried.colors_shared, carried.colors_used), (2, 1, 1, 3), "{carried:?}");
    assert!(carried.settings_on_pieces.contains(&"sparse_infill_density".to_owned()));
    assert!(carried.settings_left.iter().any(|(key, theirs, _)| key == "layer_height" && theirs == "0.12"), "{carried:?}");
    let editor = run(&document, found.commands, &machines);
    let after = editor.document();
    let own = &after.plates[0];
    assert_eq!((after.objects.len(), own.placements.len(), own.settings.palette.len()), (2, 4, 3));
    assert!(own.settings.purge.volumes.iter().flatten().all(|cell| !cell.is_empty()));
    let new = after.objects.values().find(|object| object.overrides.contains_key("sparse_infill_density")).unwrap();
    let maps: Vec<_> = own.placements.iter().filter(|placement| placement.object == new.id).map(|placement| placement.color_map.clone()).collect();
    assert_eq!(maps, vec![BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(2), SlotIndex(2))]); 2]);
    assert_eq!(after.units.len(), 2);

    for volumes in [vec![vec!["0".to_owned(), "9".to_owned()]; 4], vec![vec!["0".to_owned()]; 2], Vec::new()] {
        let mut strange = document.clone();
        strange.plates[0].settings.purge.volumes = volumes;
        let found = join(&strange, &other, &Into::Plate(plate.clone()), Some(target), &machines).unwrap();
        let after = run_all(&strange, found.commands, &machines);
        let volumes = &after.document().plates[0].settings.purge.volumes;
        assert!(volumes.len() == 3 && volumes.iter().all(|row| row.len() == 3 && row.iter().all(|cell| !cell.is_empty())), "{volumes:?}");
    }

    let found = join(&document, &other, &Into::NewPlates, Some(target), &machines).unwrap();
    let editor = run(&document, found.commands, &machines);
    let after = editor.document();
    assert_eq!((after.plates.len(), after.plates[1].placements.len(), after.objects.len()), (2, 2, 2));
    assert_eq!(after.plates[1].settings, other.plates[0].settings);
    let states: Vec<_> = after.objects.values().map(|object| object.parts[0].paint.color.used_texts().filter_map(|text| paint::states(text).ok()).flatten().max()).collect();
    assert_eq!(states, [Some(2), Some(2)]);
}

#[test]
fn a_piece_that_shares_its_unit_can_be_cut() {
    let (Some(document), Some((target, machines))) = (colored_block(), printer()) else { return };
    let other = import(Kind::Stl, &binary(&block([12.0, 12.0, 6.0], [0.0; 3]))).unwrap().unwrap().document;
    let into = Into::Plate(document.plates[0].id.clone());
    let joined = run_all(&document, crate::join(&document, &other, &into, Some(target), &machines).unwrap().commands, &machines);
    let own = document.objects.keys().next().unwrap().clone();
    let added = joined.document().objects.keys().find(|id| **id != own).unwrap().clone();
    let of = |id: &slicer_model::ObjectId| slicer_editor::UnitTarget::OfObject(id.clone().into());
    let share = slicer_editor::Command::JoinUnits { into: of(&added), units: vec![of(&own)], positions: Vec::new() };
    let mut shared = joined.document().clone();
    let placements = &mut shared.plates[0].placements;
    let mut extra = 0;
    placements.retain(|placement| {
        extra += usize::from(placement.object == own);
        placement.object != own || extra == 1
    });
    shared.units.values_mut().for_each(|unit| unit.count = 1);
    let shared = run(&shared, vec![share], &machines).document().clone();
    let piece = shared.plates[0].placements.iter().find(|placement| placement.object == own).unwrap();
    let found = cut(&shared, &piece.id, &cutting([0.0, 0.0, 10.0], [0.0, 0.0, 1.0], None), &machines).unwrap();
    let after = run(&shared, found.commands, &machines);
    let units: Vec<_> = after.document().units.values().collect();
    assert_eq!((units.len(), units[0].members.len(), units[0].count), (1, 3, 1));
}

#[test]
fn a_cut_through_the_corners_of_a_piece_leaves_closed_halves() {
    let Some((_, machines)) = printer() else { return };
    let stacked = [block([20.0, 20.0, 10.0], [0.0; 3]), block([20.0, 20.0, 10.0], [0.0, 0.0, 10.0])].map(|mut triangles| {
        triangles.retain(|[a, b, c]| !(a[2] == b[2] && b[2] == c[2] && a[2] == 10.0));
        triangles
    });
    let document = import(Kind::Stl, &binary(&stacked.concat())).unwrap().unwrap().document;
    let piece = document.plates[0].placements[0].id.clone();
    for height in [10.0, 10.0 - 1e-9, 9.5] {
        let found = cut(&document, &piece, &cutting([0.0, 0.0, height], [0.0, 0.0, 1.0], None), &machines).unwrap();
        for half in &found.halves {
            let mesh = &half.parts[0].mesh;
            let mut edges: BTreeMap<[u32; 2], i32> = BTreeMap::new();
            for [a, b, c] in &mesh.triangles {
                assert!(a != b && b != c && c != a);
                for [from, to] in [[a, b], [b, c], [c, a]] {
                    *edges.entry([*from.min(to), *from.max(to)]).or_default() += if from < to { 1 } else { -1 };
                }
            }
            assert!(edges.values().all(|count| *count == 0), "{height}");
            assert!((volume(mesh) - 400.0 * height.min(20.0 - height)).abs() < 1.0 || (volume(mesh) - 400.0 * height.max(20.0 - height)).abs() < 1.0);
        }
    }
}

#[test]
fn a_turned_piece_can_go_back_to_how_it_came() {
    let sheet = block([50.0, 2.0, 60.0], [0.0; 3]);
    let Some(found) = import(Kind::Stl, &binary(&sheet)) else { return };
    let Imported { document, report } = found.unwrap();
    assert!(report.was_turned && report.size[2] < 3.0);
    let (_, machines) = printer().unwrap();
    let object = document.objects.keys().next().unwrap();
    let back = run_or_same(&document, crate::as_it_came(&report, object).unwrap(), &machines);
    let placement = &back.document().plates[0].placements[0];
    let points: Vec<Point> = back.document().objects[object].parts[0].mesh.vertices.iter().map(|vertex| crate::flat::placed(*vertex, &placement.transform)).collect();
    let size: Point = std::array::from_fn(|axis| points.iter().map(|point| point[axis]).fold(f64::MIN, f64::max) - points.iter().map(|point| point[axis]).fold(f64::MAX, f64::min));
    assert!((size[0] - 50.0).abs() < 1e-3 && (size[1] - 2.0).abs() < 1e-3 && (size[2] - 60.0).abs() < 1e-3, "{size:?}");
}

fn colored_version(height: f64, knob: f64) -> Option<Document> {
    let mut triangles = block([30.0, 20.0, height], [0.0; 3]);
    triangles.extend(block([6.0, 6.0, knob], [12.0, 7.0, height]));
    Some(import(Kind::Stl, &binary(&triangles))?.unwrap().document)
}

fn dabbed(document: &Document, finished: bool) -> Document {
    let mut painted = document.clone();
    let id = painted.objects.keys().next().unwrap().clone();
    let object = painted.objects.get_mut(&id).unwrap();
    let part = &mut object.parts[0];
    let surface = slicer_paint::Surface::new(&part.mesh);
    let shades: Vec<_> = surface.centers.iter().map(|[_, y, z]| if *y < -9.9 && *z < 8.0 { [2; 4] } else { [0; 4] }).collect();
    let blank = vec![[0; 4]; shades.len()];
    let color = slicer_paint::canvas::write(&surface, &shades, &blank, &slicer_model::Paint::default());
    let marks: Vec<u8> = shades.iter().map(|shades| if shades[0] == 2 { 15 } else { 0 }).collect();
    let finished = if finished { slicer_paint::finish(&surface, &marks, &slicer_model::Paint::default()) } else { slicer_model::Paint::default() };
    part.paint = std::sync::Arc::new(slicer_model::PartPaint { color, finished, ..Default::default() });
    let slot = slicer_model::PaletteSlot { color: Color { red: 200, green: 0, blue: 0, alpha: 255 }, ..painted.plates[0].settings.palette[0].clone() };
    painted.plates[0].settings.palette.push(slot);
    painted.plates[0].settings.purge.volumes = vec![vec!["0".into(), "100".into()], vec!["100".into(), "0".into()]];
    painted.plates[0].placements[0].color_map.insert(ColorId(2), SlotIndex(1));
    painted
}

fn seen(document: &Document) -> ([f64; 3], [f64; 3]) {
    let placement = &document.plates[0].placements[0];
    let object = &document.objects[&placement.object];
    let points: Vec<Point> = object.parts.iter().flat_map(|part| part.mesh.vertices.iter().map(|vertex| crate::flat::placed(std::array::from_fn(|axis| crate::flat::placed(*vertex, &part.transform)[axis] as f32), &placement.transform))).collect();
    let low: Point = std::array::from_fn(|axis| points.iter().map(|point| point[axis]).fold(f64::MAX, f64::min));
    let high: Point = std::array::from_fn(|axis| points.iter().map(|point| point[axis]).fold(f64::MIN, f64::max));
    ([(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0, low[2]], crate::vector::subtract(high, low))
}

fn red(document: &Document) -> f64 {
    let object = document.objects.values().next().unwrap();
    object.parts.iter().map(|part| painted_area(&part.mesh, &part.paint.color, 2)).sum()
}

#[test]
fn a_new_version_keeps_place_size_paint_copies_and_marks() {
    let (Some(old), Some(new)) = (colored_version(16.0, 4.0), colored_version(16.0, 9.0)) else { return };
    let (_, machines) = printer().unwrap();
    let mut old = dabbed(&old, true);
    let copy = slicer_model::Placement { id: slicer_model::PlacementId("copy".into()), ..old.plates[0].placements[0].clone() };
    old.plates[0].placements.push(copy);
    old.plates[0].placements[1].transform.0[9] += 60.0;
    old.units.values_mut().for_each(|unit| unit.count = 2);
    let id = old.objects.keys().next().unwrap().clone();
    let found = crate::replace_piece(&old, &id, &new, None, &crate::Replacing::default()).unwrap();
    assert!(found.report.is_matched && !found.report.is_same_shape && found.report.paint_kept > 0.99, "{:?}", found.report);
    assert_eq!((found.report.size_rule, found.report.lost.len()), (crate::SizeRule::NewSize, 0));
    let after = run(&old, found.commands, &machines);
    let (before_at, before_size) = seen(&old);
    let (after_at, after_size) = seen(after.document());
    assert!((0..3).all(|axis| (before_at[axis] - after_at[axis]).abs() < 1e-3) && (after_size[2] - before_size[2] - 5.0).abs() < 1e-3, "{after_size:?}");
    assert!((red(&old) - red(after.document())).abs() < 1.0, "{} {}", red(&old), red(after.document()));
    let part = &after.document().objects[&id].parts[0];
    assert!((painted_area(&part.mesh, &part.paint.finished, 1) - red(&old)).abs() < 1.0);
    assert_eq!(after.document().plates[0].placements.len(), 2);
}

#[test]
fn the_persons_size_and_tilt_stay_when_the_model_is_the_same() {
    let (Some(old), Some(new)) = (colored_version(16.0, 4.0), colored_version(16.0, 4.0)) else { return };
    let (_, machines) = printer().unwrap();
    let old = dabbed(&old, false);
    let id = old.objects.keys().next().unwrap().clone();
    let tilt: [f64; 9] = [0.0, 0.0, 1.5, 0.0, 1.5, 0.0, -1.5, 0.0, 0.0];
    let tilted = run(&old, vec![slicer_editor::Command::Reshape { object: id.clone().into(), change: tilt }], &machines).document().clone();
    let found = crate::replace_piece(&tilted, &id, &new, None, &crate::Replacing::default()).unwrap();
    assert!(found.report.is_same_shape && found.report.size_rule == crate::SizeRule::KeptSize, "{:?}", found.report);
    let after = run_all(&tilted, found.commands, &machines);
    let ((before_at, before_size), (after_at, after_size)) = (seen(&tilted), seen(after.document()));
    assert!((0..3).all(|axis| (before_at[axis] - after_at[axis]).abs() < 1e-3 && (before_size[axis] - after_size[axis]).abs() < 1e-3), "{before_size:?} {after_size:?}");
    assert!((red(&tilted) - red(after.document())).abs() < 0.5);
}

#[test]
fn another_shape_says_what_was_lost_and_new_paint_wins_only_when_asked() {
    let Some(old) = colored_version(16.0, 4.0) else { return };
    let (_, machines) = printer().unwrap();
    let old = dabbed(&old, false);
    let id = old.objects.keys().next().unwrap().clone();
    let ball: Vec<[Point; 3]> = (0..24).flat_map(|ring| (0..48).map(move |side| (ring, side))).flat_map(|(ring, side)| {
        let at = |ring: i32, side: i32| -> Point {
            let (tall, wide) = (f64::from(ring) / 24.0 * std::f64::consts::PI, f64::from(side) / 48.0 * std::f64::consts::TAU);
            [25.0 * tall.sin() * wide.cos(), 25.0 * tall.sin() * wide.sin(), 25.0 - 25.0 * tall.cos()]
        };
        [[at(ring, side), at(ring + 1, side + 1), at(ring + 1, side)], [at(ring, side), at(ring, side + 1), at(ring + 1, side + 1)]]
    }).collect();
    let other = import(Kind::Stl, &binary(&ball)).unwrap().unwrap().document;
    let found = crate::replace_piece(&old, &id, &other, None, &crate::Replacing::default()).unwrap();
    assert!(!found.report.is_matched && found.report.paint_kept == 0.0 && found.report.lost_places > 0, "{:?}", found.report);
    let lost: f64 = found.report.lost.iter().map(|lost| lost.area).sum();
    assert!((lost - red(&old)).abs() < red(&old) * 0.02, "{lost} {} {:?}", red(&old), found.report);
    assert_eq!(red(run(&old, found.commands, &machines).document()), 0.0);

    let new = dabbed(&colored_version(16.0, 4.0).unwrap(), false);
    let plain = colored_version(16.0, 4.0).unwrap();
    let id = plain.objects.keys().next().unwrap().clone();
    let kept = crate::replace_piece(&plain, &id, &new, None, &crate::Replacing::default()).unwrap();
    assert_eq!((kept.report.colors_left_out, red(run_all(&plain, kept.commands, &machines).document())), (1, 0.0));
    let asked = crate::replace_piece(&plain, &id, &new, None, &crate::Replacing { paint: crate::PaintFrom::New, ..Default::default() }).unwrap();
    let after = run(&plain, asked.commands, &machines);
    let plate = &after.document().plates[0];
    let shown: Vec<Color> = plate.placements[0].color_map.values().map(|slot| plate.settings.palette[usize::from(slot.0)].color).collect();
    assert!(shown.contains(&Color { red: 200, green: 0, blue: 0, alpha: 255 }), "{shown:?}");
}

#[test]
fn several_models_and_empty_files_are_refused_with_the_reason() {
    let (Some(old), Some((target, machines))) = (colored_version(16.0, 4.0), printer()) else { return };
    let id = old.objects.keys().next().unwrap().clone();
    let small = import(Kind::Stl, &binary(&block([9.0, 9.0, 9.0], [0.0; 3]))).unwrap().unwrap().document;
    let two = run_all(&old, crate::join(&old, &small, &Into::Plate(old.plates[0].id.clone()), Some(target), &machines).unwrap().commands, &machines).document().clone();
    let Err(crate::ReplaceProblem::SeveralModels(models)) = crate::replace_piece(&old, &id, &two, None, &crate::Replacing::default()) else { panic!("two models") };
    assert_eq!(models.len(), 2);
    assert!(crate::replace_piece(&old, &id, &two, Some(&models[0].0), &crate::Replacing::default()).is_ok());
    let mut empty = small.clone();
    empty.objects.values_mut().for_each(|object| object.parts.iter_mut().for_each(|part| part.mesh = std::sync::Arc::new(Mesh::default())));
    assert_eq!(crate::replace_piece(&old, &id, &empty, None, &crate::Replacing::default()).err(), Some(crate::ReplaceProblem::NoShape));
    let mut broken = small.clone();
    broken.objects.values_mut().for_each(|object| {
        object.parts.iter_mut().for_each(|part| {
            let mut mesh = Mesh::clone(&part.mesh);
            mesh.vertices.iter_mut().step_by(3).for_each(|vertex| vertex[1] = f32::NAN);
            mesh.triangles.push([0, 1, 4_000_000]);
            part.mesh = std::sync::Arc::new(mesh);
        });
    });
    let _ = crate::replace_piece(&old, &id, &broken, None, &crate::Replacing::default());
    let _ = crate::replace_piece(&broken, broken.objects.keys().next().unwrap(), &old, None, &crate::Replacing::default());
}

const SKIN: &str = "mtllib look.mtl\nv 0 0 0\nv 40 0 0\nv 40 40 0\nv 0 40 0\nv 20 20 -9\nvt 0 0\nvt 1 0\nvt 1 1\nvt 0 1\nusemtl skin\nf 1/1 2/2 3/3 4/4\nf 2/2 1/1 5/2\nf 3/3 2/2 5/2\nf 4/4 3/3 5/2\nf 1/1 4/4 5/2\n";

fn dot_picture(size: u32, at: [f64; 2], dot: [u8; 3], ground: [u8; 3]) -> Vec<u8> {
    let share = f64::from(size) / 256.0;
    png(size, size, |x, y| if (f64::from(x) - at[0] * share).hypot(f64::from(y) - at[1] * share) < 40.0 * share { dot } else { ground })
}

fn textured_piece(picture: &[u8]) -> Option<(Document, Vec<Machine>)> {
    let (target, machines) = printer()?;
    let files = |name: &str| match name {
        "look.mtl" => Some(b"newmtl skin\nmap_Kd /home/someone/pictures/look.png\n".to_vec()),
        "/home/someone/pictures/look.png" => Some(picture.to_vec()),
        _ => None,
    };
    let options = Options { keeps_side: true, ..Options::new(target, &machines) };
    Some((from_bytes("x", Kind::Obj, SKIN.as_bytes(), &files, &options).unwrap().document, machines))
}

fn through_a_file(document: &Document, with_project: bool) -> Document {
    let folder = std::env::temp_dir().join(format!("import-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join("piece.3mf");
    let project = |written: &_| if with_project { slicer_project::write(document, written, &slicer_project::Carried::default()) } else { Vec::new() };
    slicer_threemf::save(document, None, &project, &path).expect("saved");
    let loaded = slicer_threemf::load(slicer_package::Package::read(&path).unwrap()).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    match loaded.project {
        Some(project) if with_project => slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document,
        _ => loaded.document,
    }
}

fn dot_area(document: &Document, wanted: Color) -> f64 {
    let plate = &document.plates[0];
    let placement = &plate.placements[0];
    let object = &document.objects[&placement.object];
    let part = &object.parts[0];
    let top = Mesh { vertices: part.mesh.vertices.clone(), triangles: part.mesh.triangles[..2].to_vec() };
    let near = |color: Color| [color.red.abs_diff(wanted.red), color.green.abs_diff(wanted.green), color.blue.abs_diff(wanted.blue)].iter().all(|away| *away < 12);
    let shown = placement.color_map.iter().filter(|(_, slot)| near(plate.settings.palette[usize::from(slot.0)].color));
    shown.map(|(color, _)| painted_area(&top, &part.paint.color, color.0) + if *color == object.color { painted_area(&top, &part.paint.color, 0) } else { 0.0 }).sum()
}

#[test]
fn the_picture_of_a_piece_is_kept_in_the_file_and_can_be_replaced() {
    let first = dot_picture(256, [128.0, 64.0], [20, 30, 120], [230, 180, 60]);
    let Some((document, machines)) = textured_piece(&first) else { return };
    let id = document.objects.keys().next().unwrap().clone();
    let opened = through_a_file(&document, true);
    assert_eq!(opened.objects[&id].parts[0].paint.texture, document.objects[&id].parts[0].paint.texture);
    let PictureSource::Kept(pictures) = picture_source(&opened, &id) else { panic!("kept") };
    assert_eq!((pictures.len(), pictures[0].name.as_str(), pictures[0].width, pictures[0].is_small_copy), (1, "look.png", 256, false));
    assert_eq!(picture_source(&through_a_file(&document, false), &id), PictureSource::NotKnown);

    let part = pictures[0].part.clone();
    let (red, white) = (Color { red: 210, green: 10, blue: 10, alpha: 255 }, Color { red: 250, green: 250, blue: 250, alpha: 255 });
    let second = dot_picture(2000, [60.0, 190.0], [210, 10, 10], [250, 250, 250]);
    let found = replace_picture(&opened, &id, &part, 0, "C:\\Users\\someone\\new.png", &second, None).unwrap();
    assert!(found.report.colors.len() == 2 && found.report.protected_area == 0.0 && !found.report.has_other_shape, "{:?}", found.report);
    let after = run(&opened, found.commands, &machines);
    let after = through_a_file(after.document(), true);
    let wanted = std::f64::consts::PI * (40.0 * 40.0 / 256.0f64).powi(2);
    assert!((dot_area(&after, red) - wanted).abs() < wanted * 0.08, "{} {wanted}", dot_area(&after, red));
    assert!((dot_area(&after, white) - (1600.0 - wanted)).abs() < 40.0);
    assert_eq!(after.plates[0].settings.palette.len(), 2);
    let PictureSource::Kept(pictures) = picture_source(&after, &id) else { panic!("kept") };
    assert_eq!((pictures[0].name.as_str(), pictures[0].width, pictures[0].is_small_copy), ("new.png", 2000, true));

    let back = replace_picture(&after, &id, &part, 0, "look.png", &first, None).unwrap();
    let back = run(&after, back.commands, &machines);
    assert!((dot_area(back.document(), Color { red: 20, green: 30, blue: 120, alpha: 255 }) - wanted).abs() < wanted * 0.08);
    for (name, bytes, problem) in [("text", &b"no picture"[..], PictureProblem::NotAPicture), ("empty", &b""[..], PictureProblem::NotAPicture)] {
        assert_eq!(replace_picture(&after, &id, &part, 0, name, bytes, None).err(), Some(problem));
    }
    assert_eq!(replace_picture(&after, &id, &part, 1, "x", &first, None).err(), Some(PictureProblem::NotKnown));
}

#[test]
fn a_new_picture_goes_around_protected_paint_and_reaches_every_copy() {
    let first = dot_picture(256, [128.0, 64.0], [20, 30, 120], [230, 180, 60]);
    let Some((mut document, machines)) = textured_piece(&first) else { return };
    let id = document.objects.keys().next().unwrap().clone();
    let copy = slicer_model::Placement { id: PlacementId("copy".into()), ..document.plates[0].placements[0].clone() };
    document.plates[0].placements.push(copy);
    document.plates[0].placements[1].transform.0[9] += 50.0;
    document.units.values_mut().for_each(|unit| unit.count = 2);
    let part = &mut document.objects.get_mut(&id).unwrap().parts[0];
    let mut paint = slicer_model::PartPaint::clone(&part.paint);
    paint.finished.set(1, "4");
    let kept = paint.color.get(1).to_owned();
    part.paint = Arc::new(paint);
    let part = part.id.clone();
    let second = dot_picture(256, [60.0, 190.0], [210, 10, 10], [250, 250, 250]);
    let found = replace_picture(&document, &id, &part, 0, "new.png", &second, None).unwrap();
    assert!((found.report.protected_area - 800.0).abs() < 1.0, "{:?}", found.report);
    let after = run(&document, found.commands, &machines);
    let after = after.document();
    let paint = &after.objects[&id].parts[0].paint;
    assert_eq!(paint.color.get(1), kept);
    assert_ne!(paint.color.get(0), document.objects[&id].parts[0].paint.color.get(0));
    let [one, two] = &after.plates[0].placements[..] else { panic!("two") };
    assert_eq!(one.color_map, two.color_map);
    assert_eq!(after.plates[0].settings.palette.len(), 4);
}

fn assembled() -> Option<(Document, Vec<Machine>, slicer_model::ObjectId)> {
    let mut document = dabbed(&colored_version(16.0, 4.0)?, true);
    let (_, machines) = printer()?;
    let id = document.objects.keys().next().unwrap().clone();
    let object = document.objects.get_mut(&id).unwrap();
    let mut place = slicer_model::Transform::IDENTITY;
    (place.0[9], place.0[10], place.0[11]) = (40.0, 3.0, 0.0);
    let block_mesh = |size: Point| {
        let triangles = block(size, [0.0; 3]);
        Mesh { vertices: triangles.iter().flatten().map(|corner| corner.map(|value| value as f32)).collect(), triangles: (0..triangles.len() as u32).map(|at| [at * 3, at * 3 + 1, at * 3 + 2]).collect() }
    };
    let extra = |id: &str, kind: PartKind, size: Point, transform: slicer_model::Transform| slicer_model::Part {
        id: slicer_model::PartId(id.into()),
        name: id.into(),
        kind,
        mesh: Arc::new(block_mesh(size)),
        paint: Arc::default(),
        transform,
        color: None,
        overrides: [("wall_loops".to_owned(), slicer_model::SettingValue::One("5".into()))].into(),
        source: None,
    };
    object.parts.push(extra("arm", PartKind::Normal, [12.0, 6.0, 9.0], place));
    object.parts.push(extra("helper", PartKind::Modifier, [5.0, 5.0, 5.0], slicer_model::Transform::IDENTITY));
    Some((document, machines, id))
}

#[test]
fn replacing_one_part_leaves_everything_else_alone() {
    let Some((document, machines, id)) = assembled() else { return };
    let before = &document.objects[&id];
    let arm = slicer_model::PartId("arm".into());
    let mut longer = block([12.0, 6.0, 9.0], [0.0; 3]);
    longer.extend(block([4.0, 4.0, 14.0], [4.0, 1.0, 9.0]));
    let new = import(Kind::Stl, &binary(&longer)).unwrap().unwrap().document;
    let found = crate::replace_part(&document, &id, &arm, &new, None, &crate::Replacing::default()).unwrap();
    assert!(found.report.is_matched && found.report.helpers_kept.is_empty() && found.report.paint_kept == 1.0, "{:?}", found.report);
    let after = run(&document, found.commands, &machines);
    let after = after.document();
    let object = &after.objects[&id];
    assert_eq!((object.parts.len(), &object.parts[0], &object.parts[2]), (3, &before.parts[0], &before.parts[2]));
    assert_eq!(after.plates[0].placements, document.plates[0].placements);
    let (own, old) = (&object.parts[1], &before.parts[1]);
    assert_eq!((&own.id, &own.name, &own.overrides, &own.transform), (&old.id, &old.name, &old.overrides, &old.transform));
    let bounds = |part: &slicer_model::Part| {
        let points: Vec<Point> = part.mesh.vertices.iter().map(|vertex| crate::flat::placed(*vertex, &part.transform)).collect();
        let edge = |fold: fn(f64, f64) -> f64, start: f64| -> Point { std::array::from_fn(|axis| points.iter().map(|point| point[axis]).fold(start, fold)) };
        (edge(f64::min, f64::MAX), edge(f64::max, f64::MIN))
    };
    let ((low, high), (old_low, old_high)) = (bounds(own), bounds(old));
    assert!((0..3).all(|axis| (low[axis] - old_low[axis]).abs() < 1e-3), "{low:?} {old_low:?}");
    assert!((high[2] - old_high[2] - 14.0).abs() < 1e-3 && (high[0] - old_high[0]).abs() < 1e-3, "{high:?} {old_high:?}");
}

#[test]
fn a_painted_part_keeps_its_paint_in_a_turned_and_resized_piece() {
    let Some((document, machines, id)) = assembled() else { return };
    let tilt: [f64; 9] = [0.0, 1.5, 0.0, -1.5, 0.0, 0.0, 0.0, 0.0, 1.5];
    let turned = run(&document, vec![slicer_editor::Command::Reshape { object: id.clone().into(), change: tilt }], &machines).document().clone();
    let body = turned.objects[&id].parts[0].id.clone();
    let new = colored_version(16.0, 11.0).unwrap();
    let found = crate::replace_part(&turned, &id, &body, &new, None, &crate::Replacing::default()).unwrap();
    assert!(found.report.is_matched && found.report.paint_kept > 0.99, "{:?}", found.report);
    let after = run(&turned, found.commands, &machines);
    let after = after.document();
    let edges = |document: &Document| document.objects[&id].parts[0].mesh.vertices.iter().fold([f32::MIN; 3], |most, vertex| std::array::from_fn(|axis| most[axis].max(vertex[axis])));
    assert!((red(after) - red(&turned)).abs() < 1.0, "{} {} {:?} {:?} {:?} {:?}", red(after), red(&turned), edges(after), edges(&turned), found.report, after.objects[&id].parts[0].transform);
    assert_eq!((&after.objects[&id].parts[1..], &after.plates[0].placements), (&turned.objects[&id].parts[1..], &turned.plates[0].placements));
    let (part, old) = (&after.objects[&id].parts[0], &turned.objects[&id].parts[0]);
    assert!((painted_area(&part.mesh, &part.paint.finished, 1) - painted_area(&old.mesh, &old.paint.finished, 1)).abs() < 1.0);
}

#[test]
fn a_part_is_refused_with_the_reason_and_hostile_shapes_do_no_harm() {
    let Some((document, machines, id)) = assembled() else { return };
    let arm = slicer_model::PartId("arm".into());
    let gone = slicer_model::PartId("gone".into());
    let new = colored_version(16.0, 4.0).unwrap();
    let wish = crate::Replacing::default();
    assert_eq!(crate::replace_part(&document, &id, &gone, &new, None, &wish).err(), Some(crate::ReplaceProblem::NoSuchPart));
    assert_eq!(crate::replace_part(&document, &slicer_model::ObjectId("gone".into()), &arm, &new, None, &wish).err(), Some(crate::ReplaceProblem::NoSuchPiece));
    let helper = slicer_model::PartId("helper".into());
    let found = crate::replace_part(&document, &id, &helper, &new, None, &wish).unwrap();
    let after = run(&document, found.commands, &machines);
    assert_eq!(after.document().objects[&id].parts[2].kind, PartKind::Modifier);
    let mut seed = 3_u64;
    let mut random = |most: usize| {
        seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
        (seed >> 33) as usize % most
    };
    for _ in 0..60 {
        let mut broken = new.clone();
        for part in broken.objects.values_mut().flat_map(|object| &mut object.parts) {
            let mut mesh = Mesh::clone(&part.mesh);
            for _ in 0..1 + random(4) {
                let (vertex, triangle) = (random(mesh.vertices.len()), random(mesh.triangles.len()));
                match random(4) {
                    0 => mesh.vertices[vertex][random(3)] = [f32::NAN, f32::INFINITY, 1e30, -1e-30][random(4)],
                    1 => mesh.triangles[triangle][random(3)] = u32::MAX - random(9) as u32,
                    2 => mesh.triangles.truncate(triangle + 1),
                    _ => mesh.vertices.iter_mut().for_each(|vertex| vertex[2] = 0.0),
                }
            }
            part.mesh = Arc::new(mesh);
        }
        if let Ok(found) = crate::replace_part(&document, &id, &arm, &broken, None, &wish) {
            let mut editor = Editor::new(document.clone());
            let _ = editor.run(Batch::new(Origin::Person, "x", found.commands));
            assert_eq!(editor.document().objects[&id].parts[0], document.objects[&id].parts[0]);
        }
    }
}

#[test]
#[ignore = "reads files of a folder"]
fn versions_of_one_figure_all_stand() {
    let Some((target, machines)) = printer() else { return };
    for file in std::fs::read_dir(std::env::var("FOLDER").unwrap()).unwrap().flatten() {
        let found = crate::open(&file.path(), &Options::new(target, &machines)).unwrap();
        println!("ROW {:?} {:.1?} turned {}", file.file_name(), found.report.size, found.report.was_turned);
    }
}

fn spread(old: &Document) -> Document {
    let mut old = old.clone();
    let first = old.plates[0].placements[0].clone();
    let copy = |name: &str, turn: f64, x: f64| {
        let (sine, cosine) = turn.sin_cos();
        let turned = crate::vector::multiply(&crate::flat::linear(&first.transform), &[cosine, sine, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 1.0]);
        let transform = slicer_model::Transform(std::array::from_fn(|index| if index < 9 { turned[index] } else { first.transform.0[index] + if index == 9 { x } else { 0.0 } }));
        slicer_model::Placement { id: slicer_model::PlacementId(name.into()), transform, ..first.clone() }
    };
    let mut plate = old.plates[0].clone();
    (plate.id, plate.label, plate.placements) = (slicer_model::PlateId("second".into()), "second".into(), vec![copy("c", 1.1, 0.0)]);
    old.plates[0].placements.push(copy("b", 0.7, 60.0));
    old.plates.push(plate);
    let slot = |color: Color| slicer_model::PaletteSlot { color, ..old.plates[0].settings.palette[0].clone() };
    old.shelf = vec![slot(Color { red: 1, green: 2, blue: 3, alpha: 255 }), slot(old.plates[0].settings.palette[0].color)];
    let shown = first.color_map.keys().map(|color| (*color, SlotIndex(1))).collect();
    old.unplaced.push(slicer_model::Placement { color_map: shown, ..copy("d", 0.4, 0.0) });
    old.units.values_mut().for_each(|unit| unit.count = 4);
    old
}

#[test]
fn every_copy_on_every_plate_gets_the_new_colors_and_one_undo_brings_all_back() {
    let (Some(plain), Some(taller)) = (colored_version(16.0, 4.0), colored_version(16.0, 9.0)) else { return };
    let (_, machines) = printer().unwrap();
    let (old, new) = (spread(&plain), dabbed(&taller, true));
    let id = old.objects.keys().next().unwrap().clone();
    for paint in [crate::PaintFrom::New, crate::PaintFrom::Old] {
        let found = crate::replace_piece(&old, &id, &new, None, &crate::Replacing { paint, ..Default::default() }).unwrap();
        let mut editor = run_all(&old, found.commands, &machines);
        let after = editor.document().clone();
        assert_eq!(after.plates.iter().map(|plate| plate.placements.len()).collect::<Vec<_>>(), [2, 1]);
        let used = printing_colors(&after.objects[&id]);
        for (plate, placement) in after.plates.iter().flat_map(|plate| plate.placements.iter().map(move |placement| (plate, placement))) {
            assert!(used.iter().all(|color| placement.color_map.get(color).is_some_and(|slot| usize::from(slot.0) < plate.settings.palette.len())), "{paint:?} {:?} {used:?}", placement.color_map);
        }
        assert!(used.iter().all(|color| after.unplaced[0].color_map.get(color).is_some_and(|slot| usize::from(slot.0) < after.shelf.len())), "{paint:?} {:?}", after.unplaced[0].color_map);
        let shown = |map: &BTreeMap<ColorId, SlotIndex>, palette: &[slicer_model::PaletteSlot]| used.iter().map(|color| palette[usize::from(map[color].0)].color).collect::<Vec<_>>();
        assert_eq!(shown(&after.unplaced[0].color_map, &after.shelf), shown(&after.plates[0].placements[0].color_map, &after.plates[0].settings.palette), "{paint:?}");
        for (own, other) in old.plates.iter().flat_map(|plate| &plate.placements).zip(after.plates.iter().flat_map(|plate| &plate.placements)) {
            let foot = |document: &Document, placement: &slicer_model::Placement| {
                let points: Vec<Point> = document.objects[&id].parts.iter().flat_map(|part| part.mesh.vertices.iter().map(|vertex| crate::flat::placed(crate::flat::placed(*vertex, &part.transform).map(|value| value as f32), &placement.transform))).collect();
                let edge = |axis: usize, most: bool| points.iter().map(|point| point[axis]).fold(if most { f64::MIN } else { f64::MAX }, if most { f64::max } else { f64::min });
                [(edge(0, false) + edge(0, true)) / 2.0, (edge(1, false) + edge(1, true)) / 2.0, edge(2, false)]
            };
            let (before, now) = (foot(&old, own), foot(&after, other));
            assert!((0..3).all(|axis| (before[axis] - now[axis]).abs() < 1e-2), "{before:?} {now:?}");
        }
        while editor.undo(slicer_editor::Origin::Person).is_ok() {}
        let before = Editor::new(old.clone());
        assert_eq!(editor.document().shelf, before.document().shelf);
        assert!(editor.document().plates == before.document().plates && editor.document().unplaced == before.document().unplaced);
        assert!(*editor.document() == *before.document());
    }
}

fn printing_colors(object: &slicer_model::Object) -> Vec<ColorId> {
    crate::scene::printing(object).into_iter().collect()
}

#[test]
fn a_file_replaced_by_itself_changes_nothing() {
    let Some(old) = colored_version(16.0, 4.0) else { return };
    let (_, machines) = printer().unwrap();
    let old = spread(&dabbed(&old, true));
    let id = old.objects.keys().next().unwrap().clone();
    let found = crate::replace_piece(&old, &id, &old, None, &crate::Replacing::default()).unwrap();
    assert!(found.report.is_same_shape && found.report.lost.is_empty() && found.report.new_surface == 0.0, "{:?}", found.report);
    let after = run_all(&old, found.commands, &machines).document().clone();
    assert_eq!(old.objects[&id].parts[0].paint, after.objects[&id].parts[0].paint);
    for (own, other) in old.plates.iter().flat_map(|plate| &plate.placements).zip(after.plates.iter().flat_map(|plate| &plate.placements)) {
        assert!(own.transform.0.iter().zip(&other.transform.0).all(|(a, b)| (a - b).abs() < 1e-3), "{own:?} {other:?}");
    }
}

#[test]
fn one_part_gets_the_size_that_was_asked_for_or_the_report_says_so() {
    let (Some(old), Some(file)) = (colored_version(16.0, 4.0), colored_version(16.0, 4.0)) else { return };
    let (_, machines) = printer().unwrap();
    let id = old.objects.keys().next().unwrap().clone();
    let larger = run(&old, vec![slicer_editor::Command::Reshape { object: id.clone().into(), change: [1.5, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0, 1.5] }], &machines).document().clone();
    let part = larger.objects[&id].parts[0].id.clone();
    for (size, height) in [(crate::SizeFrom::Automatic, 30.0), (crate::SizeFrom::Old, 30.0), (crate::SizeFrom::New, 20.0)] {
        let found = crate::replace_part(&larger, &id, &part, &file, None, &crate::Replacing { size, ..Default::default() }).unwrap();
        let after = run_all(&larger, found.commands, &machines);
        let ((before, _), (at, now)) = (seen(&larger), seen(after.document()));
        assert!((now[2] - height).abs() < 1e-2 && (found.report.size_after[2] - now[2]).abs() < 1e-2, "{size:?} {now:?} {:?}", found.report);
        assert!((0..3).all(|axis| (before[axis] - at[axis]).abs() < 1e-2), "{size:?} {before:?} {at:?}");
    }
}

fn several(models: &[(&str, Document)]) -> Document {
    let (target, machines) = printer().unwrap();
    let named = |(name, document): &(&str, Document)| {
        let mut document = document.clone();
        document.objects.values_mut().for_each(|object| object.name = (*name).to_owned());
        document
    };
    let mut all = named(&models[0]);
    for model in &models[1..] {
        let joined = crate::join(&all, &named(model), &Into::Plate(all.plates[0].id.clone()), Some(target), &machines).unwrap();
        all = run_all(&all, joined.commands, &machines).document().clone();
    }
    all
}

fn solid(size: Point) -> Document {
    import(Kind::Stl, &binary(&block(size, [0.0; 3]))).unwrap().unwrap().document
}

fn named_object<'a>(document: &'a Document, name: &str) -> &'a slicer_model::Object {
    document.objects.values().find(|object| object.name == name).unwrap_or_else(|| panic!("no {name}"))
}

#[test]
fn a_project_made_again_updates_adds_and_never_removes() {
    let Some((target, machines)) = printer() else { return };
    let old = several(&[("cup", dabbed(&colored_version(16.0, 4.0).unwrap(), true)), ("ring", solid([40.0, 38.0, 5.0])), ("peg", solid([9.0, 9.0, 30.0]))]);
    let new = several(&[("flag", solid([25.0, 3.0, 40.0])), ("ring", solid([40.0, 38.0, 5.0])), ("Cup.stl", colored_version(16.0, 9.0).unwrap())]);
    let found = crate::replace_project(&old, None, &new, &crate::Replacing::default(), Some(target), &machines).unwrap();
    let report = &found.report;
    let ids = |name: &str| named_object(&old, name).id.clone();
    assert_eq!(report.swapped.iter().map(|swapped| swapped.object.clone()).collect::<Vec<_>>(), [ids("cup")]);
    assert_eq!((report.unchanged.clone(), report.gone.iter().map(|gone| gone.name.clone()).collect::<Vec<_>>()), (vec![ids("ring")], vec!["peg".to_owned()]));
    assert_eq!((report.added.len(), report.added[0].1.as_str(), report.failed.len(), report.not_added.len()), (1, "flag", 0, 0));

    let mut editor = Editor::new(old.clone());
    editor.set_machines(machines.clone());
    let before = editor.document().clone();
    for step in found.steps {
        editor.run(Batch::new(Origin::Person, "made again", step).in_gesture(slicer_editor::GestureId(77))).unwrap();
    }
    let after = editor.document().clone();
    assert_eq!((after.plates.len(), after.plates[0].placements.len(), after.objects.len()), (1, 4, 4));
    for name in ["ring", "peg"] {
        assert_eq!(named_object(&after, name), named_object(&old, name));
        let place = |document: &Document| document.plates[0].placements.iter().find(|placement| placement.object == ids(name)).cloned();
        assert_eq!(place(&after), place(&old));
    }
    let paint = |document: &Document| {
        let part = &named_object(document, "cup").parts[0];
        painted_area(&part.mesh, &part.paint.color, 2)
    };
    assert!((paint(&after) - paint(&old)).abs() < 1.0 && paint(&old) > 100.0);
    editor.undo(Origin::Person).unwrap();
    assert!(*editor.document() == before, "one undo step");
}

#[test]
fn pieces_with_useless_names_are_found_by_their_shape() {
    let Some((target, machines)) = printer() else { return };
    let round = |sides: u32, tall: f64| {
        let at = |side: u32, z: f64| -> Point { let turn = f64::from(side) / f64::from(sides) * std::f64::consts::TAU; [12.0 + 12.0 * turn.cos(), 12.0 + 12.0 * turn.sin(), z] };
        let triangles: Vec<[Point; 3]> = (0..sides).flat_map(|side| [[at(side, 0.0), at(side + 1, 0.0), at(side + 1, tall)], [at(side, 0.0), at(side + 1, tall), at(side, tall)], [[12.0, 12.0, 0.0], at(side + 1, 0.0), at(side, 0.0)], [[12.0, 12.0, tall], at(side, tall), at(side + 1, tall)]]).collect();
        import(Kind::Stl, &binary(&triangles)).unwrap().unwrap().document
    };
    let old = several(&[("Object_1", round(40, 24.0)), ("Object_2", solid([24.0, 24.0, 24.0]))]);
    let new = several(&[("mesh a", solid([24.0, 24.0, 26.0])), ("mesh b", round(64, 26.0))]);
    let found = crate::replace_project(&old, None, &new, &crate::Replacing::default(), Some(target), &machines).unwrap();
    let pairs: std::collections::BTreeSet<(String, String)> = found.report.swapped.iter().map(|swapped| (swapped.name.clone(), new.objects[&swapped.model].name.clone())).collect();
    let wanted = [("Object_1", "mesh b"), ("Object_2", "mesh a")].map(|(old, new)| (old.to_owned(), new.to_owned()));
    assert_eq!(pairs, wanted.into(), "{:?}", found.report);

    let nothing = several(&[("x", solid([2.0, 90.0, 3.0])), ("y", solid([4.0, 4.0, 80.0]))]);
    assert_eq!(crate::replace_project(&old, None, &nothing, &crate::Replacing::default(), Some(target), &machines).err(), Some(crate::ProjectProblem::NothingAlike));
    assert_eq!(crate::replace_project(&old, Some(&slicer_model::PlateId("no".into())), &new, &crate::Replacing::default(), Some(target), &machines).err(), Some(crate::ProjectProblem::NoSuchPlate));
}

#[test]
fn one_plate_made_again_leaves_the_other_plates_alone() {
    let Some((target, machines)) = printer() else { return };
    let first = several(&[("cup", colored_version(16.0, 4.0).unwrap()), ("ring", solid([40.0, 38.0, 5.0]))]);
    let extra = several(&[("cup", colored_version(16.0, 4.0).unwrap()), ("box", solid([20.0, 20.0, 12.0]))]);
    let joined = crate::join(&first, &extra, &Into::NewPlates, Some(target), &machines).unwrap();
    let old = run_all(&first, joined.commands, &machines).document().clone();
    let new = several(&[("cup", colored_version(16.0, 9.0).unwrap()), ("box", solid([20.0, 20.0, 15.0])), ("new", solid([7.0, 30.0, 7.0]))]);
    let plate = old.plates[1].id.clone();
    let found = crate::replace_project(&old, Some(&plate), &new, &crate::Replacing::default(), Some(target), &machines).unwrap();
    let mut editor = Editor::new(old.clone());
    editor.set_machines(machines.clone());
    for step in found.steps {
        editor.run(Batch::new(Origin::Claude, "made again", step).in_gesture(slicer_editor::GestureId(5))).unwrap();
    }
    let after = editor.document();
    assert_eq!(after.plates[0], old.plates[0]);
    for placement in &old.plates[0].placements {
        assert_eq!(after.objects[&placement.object], old.objects[&placement.object]);
    }
    assert_eq!((after.plates.len(), after.plates[1].placements.len()), (2, 3));
    assert_eq!((found.report.swapped.len(), found.report.added.len(), found.report.gone.len()), (2, 1, 0));
}

#[test]
fn a_project_made_again_with_the_same_mesh_but_another_height_is_not_called_unchanged() {
    let (Some(old), Some((target, machines))) = (colored_version(16.0, 4.0), printer()) else { return };
    let id = old.objects.keys().next().unwrap().clone();
    let taller = run(&old, vec![slicer_editor::Command::Reshape { object: id.clone().into(), change: [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.5] }], &machines).document().clone();
    let mut moved = old.clone();
    let part = moved.objects.get_mut(&id).unwrap();
    let mut second = part.parts[0].clone();
    second.id = slicer_model::PartId("second".into());
    part.parts.push(second);
    let mut apart = moved.clone();
    apart.objects.get_mut(&id).unwrap().parts[1].transform.0[11] += 20.0;
    for (from, to, height) in [(&old, &taller, 30.0), (&moved, &apart, 40.0)] {
        let found = crate::replace_project(from, None, to, &crate::Replacing::default(), Some(target), &machines).unwrap();
        assert!(found.report.unchanged.is_empty(), "{:?}", found.report);
        let mut editor = Editor::new(from.clone());
        editor.set_machines(machines.clone());
        found.steps.into_iter().for_each(|step| drop(editor.run(Batch::new(Origin::Person, "again", step)).unwrap()));
        assert!((seen(editor.document()).1[2] - height).abs() < 0.1, "{:?} {:?}", seen(editor.document()), found.report.swapped);
    }
    let same = crate::replace_project(&moved, None, &moved, &crate::Replacing::default(), Some(target), &machines).unwrap();
    assert!(same.steps.is_empty() && same.report.unchanged.len() == 1);
}


#[test]
fn a_model_opens_with_another_picture_from_the_disk() {
    let Some((target, machines)) = printer() else { return };
    let folder = std::env::temp_dir().join(format!("pictures-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let write = |name: &str, bytes: &[u8]| {
        let path = folder.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    };
    let model = write("figure.obj", SKIN.as_bytes());
    write("look.mtl", b"newmtl skin\nmap_Kd look.png\n");
    write("look.png", &dot_picture(256, [128.0, 64.0], [20, 30, 120], [230, 180, 60]));
    let other = write("other.png", &dot_picture(256, [60.0, 190.0], [210, 10, 10], [250, 250, 250]));
    let text = write("text.png", b"hello");
    let options = Options { keeps_side: true, ..Options::new(target, &machines) };
    let red_color = Color { red: 210, green: 10, blue: 10, alpha: 255 };
    let wanted = std::f64::consts::PI * (40.0 * 40.0 / 256.0f64).powi(2);
    let opened = open_with_picture(&model, "look.png", &other, &options).unwrap().document;
    assert!((dot_area(&opened, red_color) - wanted).abs() < wanted * 0.08);
    assert_eq!(dot_area(&crate::open(&model, &options).unwrap().document, red_color), 0.0);
    assert_eq!(open_with_picture(&model, "look.png", &text, &options).err(), Some(ImportError::NotThisKind));
    assert_eq!(open_with_picture(&model, "unknown.png", &other, &options).err(), Some(ImportError::NotThisKind));
    assert_eq!(open_with_picture(&model, "look.png", &folder.join("gone.png"), &options).err(), Some(ImportError::Unreadable));

    let old = crate::open(&model, &options).unwrap().document;
    let id = old.objects.keys().next().unwrap().clone();
    let found = crate::replace_piece(&old, &id, &opened, None, &crate::Replacing { paint: crate::PaintFrom::New, ..Default::default() }).unwrap();
    let after = run(&old, found.commands, &machines);
    assert!((dot_area(after.document(), red_color) - wanted).abs() < wanted * 0.08);
    assert!(matches!(picture_source(after.document(), &id), PictureSource::Kept(_)));
    std::fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_figure_whose_own_color_is_nowhere_on_the_plate_can_still_be_replaced() {
    let Some((_, machines)) = printer() else { return };
    let mut old = dabbed(&colored_version(16.0, 4.0).unwrap(), false);
    let id = old.objects.keys().next().unwrap().clone();
    let part = &mut old.objects.get_mut(&id).unwrap().parts[0];
    let mut paint = slicer_model::PartPaint::clone(&part.paint);
    (0..part.mesh.triangles.len()).filter(|triangle| paint.color.get(*triangle).is_empty()).collect::<Vec<_>>().into_iter().for_each(|triangle| paint.color.set(triangle, "0C"));
    let states: std::collections::BTreeSet<u8> = paint.color.used_texts().flat_map(|text| paint::states(text).unwrap()).collect();
    assert!(states.contains(&3));
    if states.contains(&0) {
        paint.color = paint.color.replace_texts(|text| paint::renumber(text, |state| if state == 0 { 3 } else { state })).unwrap();
    }
    part.paint = Arc::new(paint);
    let slot = old.plates[0].placements[0].color_map[&ColorId(1)];
    old.plates[0].placements[0].color_map = [(ColorId(2), SlotIndex(1)), (ColorId(3), slot)].into();
    for (new, matched) in [(colored_version(16.0, 14.0).unwrap(), true), (solid([5.0, 5.0, 70.0]), false)] {
        let found = crate::replace_piece(&old, &id, &new, None, &crate::Replacing::default()).unwrap();
        assert_eq!((found.report.is_matched, found.report.colors_placed.clone()), (matched, vec![(ColorId(1), slot)]));
        let after = run(&old, found.commands, &machines);
        assert_eq!(after.document().plates[0].placements[0].color_map.get(&ColorId(1)), Some(&slot));
        assert_eq!(after.document().plates[0].settings.palette.len(), 2);
    }
}

#[test]
fn copies_of_other_sizes_in_a_file_keep_their_sizes_when_joined() {
    let Some((target, machines)) = printer() else { return };
    let (document, mut other) = (solid([20.0, 20.0, 20.0]), solid([30.0, 10.0, 10.0]));
    let mut small = other.plates[0].placements[0].clone();
    small.id = slicer_model::PlacementId("small".into());
    small.transform = slicer_model::Transform(std::array::from_fn(|index| if index < 9 { small.transform.0[index] * 0.5 } else { small.transform.0[index] }));
    let mut turned = other.plates[0].placements[0].clone();
    turned.id = slicer_model::PlacementId("turned".into());
    turned.transform = slicer_model::Transform([0.0, 1.0, 0.0, -1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 40.0, 40.0, turned.transform.0[11]]);
    other.plates[0].placements.extend([small, turned]);
    let unit = other.units.values_mut().next().unwrap();
    unit.count = 3;
    let sizes = |document: &Document| {
        let size = |placement: &slicer_model::Placement| {
            let shape: f64 = placement.transform.0[..3].iter().map(|value| value * value).sum::<f64>().sqrt();
            (shape * 1000.0).round() as i64
        };
        let mut sizes: Vec<i64> = document.plates.iter().flat_map(|plate| &plate.placements).map(size).collect();
        sizes.sort_unstable();
        sizes
    };
    for into in [Into::Plate(document.plates[0].id.clone()), Into::NewPlates] {
        let joined = crate::join(&document, &other, &into, Some(target), &machines).unwrap();
        let after = run_all(&document, joined.commands, &machines);
        assert_eq!(sizes(after.document()), [500, 1000, 1000, 1000], "{into:?}");
        assert_eq!(after.document().objects.len(), 3);
    }
}

fn bumpy(change: impl Fn(Point) -> Point, is_other_mesh: bool, is_mirrored: bool) -> Document {
    let (around, along) = if is_other_mesh { (70, 50) } else { (60, 44) };
    let at = |ring: usize, side: usize| -> Point {
        let (tall, wide) = (ring as f64 / along as f64 * std::f64::consts::PI, (side % around) as f64 / around as f64 * std::f64::consts::TAU);
        let bump = 1.0 + 0.25 * (-((wide - 1.1).powi(2) * 9.0 + (tall - 1.2).powi(2) * 9.0)).exp() + 0.15 * (-((wide - 3.9).powi(2) * 6.0 + (tall - 2.0).powi(2) * 6.0)).exp();
        let base = |point: Point| [point[0], point[1], point[2].max(-18.0)];
        change(base([16.0 * bump * tall.sin() * wide.cos(), 12.0 * bump * tall.sin() * wide.sin(), 25.0 * bump * tall.cos()]))
    };
    let triangles: Vec<[Point; 3]> = (0..along).flat_map(|ring| (0..around).map(move |side| (ring, side))).flat_map(|(ring, side)| [[at(ring, side), at(ring + 1, side), at(ring + 1, side + 1)], [at(ring, side), at(ring + 1, side + 1), at(ring, side + 1)]]).filter(|corners| length(area_vector(*corners)) > 1e-9).map(|[a, b, c]| if is_mirrored { [a, c, b] } else { [a, b, c] }).collect();
    let (target, machines) = printer().unwrap();
    from_bytes("figure", Kind::Stl, &binary(&triangles), &no_files, &Options { units: Some(Units::Millimeters), keeps_side: true, ..Options::new(target, &machines) }).unwrap().document
}

#[test]
fn the_same_shape_in_another_size_or_mirrored_keeps_all_its_paint() {
    if printer().is_none() {
        return;
    }
    let (_, machines) = printer().unwrap();
    let plain = bumpy(|point| point, false, false);
    let mut old = dabbed(&plain, true);
    let id = old.objects.keys().next().unwrap().clone();
    let surface = slicer_paint::Surface::new(&old.objects[&id].parts[0].mesh);
    let shades: Vec<_> = surface.centers.iter().map(|[x, y, z]| if *y < -6.0 && *z > 20.0 || *x > 13.0 && *z < 15.0 { [2; 4] } else { [0; 4] }).collect();
    let color = slicer_paint::canvas::write(&surface, &shades, &vec![[0; 4]; shades.len()], &slicer_model::Paint::default());
    old.objects.get_mut(&id).unwrap().parts[0].paint = Arc::new(slicer_model::PartPaint { color, ..Default::default() });
    let share = |document: &Document| {
        let part = &document.objects[&id].parts[0];
        let whole: f64 = part.mesh.triangles.iter().map(|corners| length(area_vector(corners.map(|corner| part.mesh.vertices[corner as usize].map(f64::from))))).sum();
        painted_area(&part.mesh, &part.paint.color, 2) / whole
    };
    let sized = |x: f64, y: f64, z: f64| move |point: Point| [point[0] * x, point[1] * y, point[2] * z];
    for is_other_mesh in [false, true] {
        let check = |name: &str, new: Document, wanted: Option<[f64; 3]>| {
            let found = crate::replace_piece(&old, &id, &new, None, &crate::Replacing::default()).unwrap();
            let least = if is_other_mesh { 0.97 } else { 0.9999 };
            assert!(found.report.paint_kept > least, "{name} {is_other_mesh} {:?}", found.report);
            let after = run_all(&old, found.commands, &machines).document().clone();
            assert!((share(&after) / share(&old) - 1.0).abs() < if is_other_mesh { 0.06 } else { 0.04 }, "{name} {is_other_mesh} {} {}", share(&after), share(&old));
            let (_, size) = seen(&after);
            let wanted = wanted.unwrap_or(seen(&old).1);
            assert!((0..3).all(|axis| (size[axis] / wanted[axis] - 1.0).abs() < 0.02), "{name} {is_other_mesh} {size:?} {wanted:?}");
        };
        for scale in [0.5, 0.7, 0.9, 0.97, 1.03, 1.1, 1.5, 2.0] {
            check(&format!("scale {scale}"), bumpy(sized(scale, scale, scale), is_other_mesh, false), None);
        }
        let own = seen(&old).1;
        for by in [[1.1, 1.0, 1.0], [1.0, 1.0, 1.3], [0.8, 1.2, 1.0], [1.4, 0.9, 1.2]] {
            check(&format!("axes {by:?}"), bumpy(sized(by[0], by[1], by[2]), is_other_mesh, false), Some(std::array::from_fn(|axis| own[axis] * by[axis])));
        }
        check("mirrored", bumpy(sized(-1.0, 1.0, 1.0), is_other_mesh, true), None);
        check("mirrored and larger", bumpy(sized(1.0 * 1.2, -1.2, 1.2), is_other_mesh, true), None);
        let (cosine, sine) = (0.4_f64.cos(), 0.4_f64.sin());
        check("leaning", bumpy(move |[x, y, z]| [(x * cosine - z * sine) * 1.3, y * 1.3, (x * sine + z * cosine) * 1.3], is_other_mesh, false), None);
        check("turned", bumpy(|[x, y, z]| [-y * 1.2, x * 1.2, z * 1.2], is_other_mesh, false), None);
    }
}

#[test]
fn a_new_picture_never_borrows_a_roll_of_another_material() {
    let first = dot_picture(256, [128.0, 64.0], [20, 30, 120], [230, 180, 60]);
    let Some((mut document, machines)) = textured_piece(&first) else { return };
    let id = document.objects.keys().next().unwrap().clone();
    let part = document.objects[&id].parts[0].id.clone();
    let second = dot_picture(256, [128.0, 64.0], [210, 10, 10], [250, 250, 250]);
    let shades = replace_picture(&document, &id, &part, 0, "new.png", &second, None).unwrap().report.colors;
    let petg = |mut slot: slicer_model::PaletteSlot, color: Color| {
        slot.color = color;
        slot.filament.changes.insert("filament_type".into(), slicer_model::SettingValue::Many(vec!["PETG".into()]));
        slot
    };
    let palette = &mut document.plates[0].settings.palette;
    let model = palette[0].clone();
    palette.insert(0, petg(model.clone(), Color { red: 1, green: 2, blue: 3, alpha: 255 }));
    palette.push(petg(model, shades[0]));
    let count = palette.len();
    document.plates[0].settings.purge.volumes = vec![vec!["300".into(); count]; count];
    for placement in &mut document.plates[0].placements {
        placement.color_map.values_mut().for_each(|slot| slot.0 += 1);
    }
    let found = replace_picture(&document, &id, &part, 0, "new.png", &second, None).unwrap();
    let after = run(&document, found.commands, &machines);
    let plate = &after.document().plates[0];
    for slot in plate.placements[0].color_map.values() {
        let kind = plate.settings.palette[usize::from(slot.0)].filament.changes.get("filament_type");
        assert!(kind.is_none(), "{slot:?} {kind:?}");
    }
}

#[test]
fn small_paint_and_paint_of_another_part_come_along_whole() {
    let Some((_, machines)) = printer() else { return };
    let mut old = colored_block().unwrap();
    let id = old.objects.keys().next().unwrap().clone();
    let one_spot = |color: u8| {
        let mut count = 0;
        slicer_paint::canvas::tree(5, move |_| {
            count += 1;
            if count == 700 { color } else { 0 }
        })
    };
    let object = old.objects.get_mut(&id).unwrap();
    let mut second = object.parts[0].clone();
    second.id = slicer_model::PartId("second".into());
    second.transform.0[9] += 100.0;
    second.color = Some(ColorId(2));
    for (part, color) in [(&mut object.parts[0], 2), (&mut second, 1)] {
        let mut paint = slicer_model::PartPaint::default();
        paint.color.set(0, &one_spot(color));
        part.paint = Arc::new(paint);
    }
    object.parts.push(second);
    let mut new = old.clone();
    let object = new.objects.get_mut(&id).unwrap();
    let moved = object.parts.pop().unwrap();
    let mut mesh = Mesh::clone(&object.parts[0].mesh);
    let first = mesh.vertices.len() as u32;
    mesh.vertices.extend(moved.mesh.vertices.iter().map(|vertex| [vertex[0] + 100.0, vertex[1], vertex[2]]));
    mesh.triangles.extend(moved.mesh.triangles.iter().map(|corners| corners.map(|corner| corner + first)));
    object.parts[0].mesh = Arc::new(mesh);
    object.parts[0].paint = Arc::default();
    let count = moved.mesh.triangles.len();

    let found = crate::replace_piece(&old, &id, &new, None, &crate::Replacing::default()).unwrap();
    let after = run(&old, found.commands, &machines);
    let part = &after.document().objects[&id].parts[0];
    let base = part.color.unwrap_or(after.document().objects[&id].color).0;
    let shown = |triangle: usize| -> std::collections::BTreeSet<u8> { paint::states(part.paint.color.get(triangle)).unwrap().into_iter().map(|state| if state == 0 { base } else { state }).collect() };
    assert_eq!((shown(0), shown(count)), ([1, 2].into(), [1, 2].into()));
    assert_eq!((shown(1), shown(count + 1)), ([1].into(), [2].into()));
}

#[test]
fn new_paint_never_borrows_a_roll_of_another_material() {
    let Some((_, machines)) = printer() else { return };
    let mut old = colored_block().unwrap();
    let new = old.clone();
    let id = old.objects.keys().next().unwrap().clone();
    let settings = &mut old.plates[0].settings;
    for slot in &mut settings.palette {
        slot.color.blue ^= 90;
    }
    let mut other = new.plates[0].settings.palette.clone();
    for slot in &mut other {
        slot.filament.changes.insert("filament_type".into(), slicer_model::SettingValue::Many(vec!["PETG".into()]));
    }
    other.append(&mut settings.palette);
    settings.palette = other;
    settings.purge.volumes = vec![vec!["300".into(); 4]; 4];
    for placement in &mut old.plates[0].placements {
        placement.color_map.values_mut().for_each(|slot| slot.0 += 2);
    }
    let replacing = crate::Replacing { paint: crate::PaintFrom::New, ..Default::default() };
    let found = crate::replace_piece(&old, &id, &new, None, &replacing).unwrap();
    let after = run(&old, found.commands, &machines);
    let plate = &after.document().plates[0];
    for slot in plate.placements.iter().flat_map(|placement| placement.color_map.values()) {
        assert!(!plate.settings.palette[usize::from(slot.0)].filament.changes.contains_key("filament_type"), "{slot:?}");
    }
}
