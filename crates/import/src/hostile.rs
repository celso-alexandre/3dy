use std::cell::Cell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{Color, ColorId, Document, Machine, PartKind, PlacementId, SettingValue, SlotIndex, Transform};
use slicer_profiles::{Catalog, Target};

use crate::build::{Imported, Options, from_bytes};
use crate::raw::Raw;
use crate::vector::{Point, cross, dot, subtract};
use crate::*;

static CATALOG: LazyLock<Option<Catalog>> = LazyLock::new(|| Catalog::installed().ok().filter(|catalog| !catalog.targets.is_empty()));

fn printer() -> Option<(&'static Target, Vec<Machine>)> {
    let catalog = CATALOG.as_ref()?;
    let target = catalog.targets.iter().max_by_key(|target| target.machine.places.len())?;
    Some((target, catalog.machines()))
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

fn import_with(kind: Kind, bytes: &[u8], files: Reader) -> Option<Result<Imported, ImportError>> {
    let (target, machines) = printer()?;
    Some(from_bytes("piece", kind, bytes, files, &Options::new(target, &machines)))
}

fn import(kind: Kind, bytes: &[u8]) -> Option<Result<Imported, ImportError>> {
    import_with(kind, bytes, &|_| None)
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("3dy-import-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(path.join("own")).unwrap();
        Self(path)
    }

    fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::File::create(&path).unwrap().write_all(bytes).unwrap();
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn within<T: Send + 'static>(time: Duration, work: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(work()));
    answer.recv_timeout(time).expect("finished in time")
}

fn png(width: u32, height: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Grayscale);
    encoder.set_depth(png::BitDepth::One);
    let row = vec![0x55; (width as usize).div_ceil(8) * height as usize];
    encoder.write_header().unwrap().write_image_data(&row).unwrap();
    bytes
}

#[test]
fn only_ordinary_files_are_opened() {
    let Some((target, machines)) = printer() else { return };
    let folder = Folder::new("devices");
    let link = folder.0.join("zero.stl");
    std::os::unix::fs::symlink("/dev/zero", &link).unwrap();
    let pipe = folder.0.join("pipe.obj");
    assert!(std::process::Command::new("mkfifo").arg(&pipe).status().unwrap().success());
    for path in [link, pipe] {
        let machines = machines.clone();
        let found = within(Duration::from_secs(5), move || open(&path, &Options::new(target, &machines)).err());
        assert_eq!(found, Some(ImportError::Unreadable));
    }
}

#[test]
fn companions_come_only_from_the_folder_of_the_file() {
    let folder = Folder::new("companions");
    folder.put("secret.mtl", b"newmtl a\n");
    folder.put("own/look.mtl", b"newmtl b\n");
    std::os::unix::fs::symlink("../secret.mtl", folder.0.join("own/link.mtl")).unwrap();
    std::os::unix::fs::symlink("look.mtl", folder.0.join("own/near.mtl")).unwrap();
    let figure = folder.0.join("own/figure.obj");
    let files = beside(&figure);
    assert_eq!(files("C:\\work\\look.mtl"), Some(b"newmtl b\n".to_vec()));
    assert!(files("near.mtl").is_some());
    for name in ["../secret.mtl", "link.mtl", "/etc/hostname", "/dev/zero", ".."] {
        assert_eq!(files(name), None, "{name}");
    }
    assert!(beside(Path::new("figure.obj"))("nothing.mtl").is_none());
}

#[test]
fn many_large_pictures_are_not_all_kept_in_memory() {
    let bytes = png(8192, 8192);
    let count = 24;
    let mut text = "mtllib a.mtl\nv 0 0 0\nv 40 0 0\nv 0 40 0\nv 0 0 40\nvt 0 0\nvt 1 0\nvt 0 1\n".to_owned();
    let mut look = String::new();
    for index in 0..count {
        look.push_str(&format!("newmtl m{index}\nmap_Kd {index}.png\n"));
        text.push_str(&format!("usemtl m{index}\nf 1/1 2/2 3/3\n"));
    }
    text.push_str("f 1/1 2/2 4/3\nf 2/1 3/2 4/3\nf 3/1 1/2 4/3\n");
    let files = |name: &str| Some(if name == "a.mtl" { look.clone().into_bytes() } else { bytes.clone() });
    let mut notes = Vec::new();
    let raw = obj::read(text.as_bytes(), &files, &mut notes).unwrap();
    let kept: usize = raw.pictures.iter().map(|picture| picture.pixels.len() * 3).sum();
    assert!(kept <= 512 << 20, "{} MB", kept >> 20);
    assert!(raw.textured.iter().flat_map(|textured| textured.picture).all(|picture| usize::from(picture) < raw.pictures.len()));
}

#[test]
fn a_companion_is_read_once_however_often_it_is_named() {
    let count = Cell::new(0);
    let files = |_: &str| {
        count.set(count.get() + 1);
        None
    };
    let text = format!("{}v 0 0 0\nv 9 0 0\nv 0 9 0\nf 1 2 3\n", "mtllib gone.mtl\n".repeat(5000));
    let mut notes = Vec::new();
    obj::read(text.as_bytes(), &files, &mut notes).unwrap();
    assert_eq!((count.get(), notes.len()), (1, 1));
}

#[test]
fn hostile_faces_and_openings_end_in_time() {
    if printer().is_none() {
        return;
    }
    let count = 150_000;
    let around = |index: usize| (index as f64 / count as f64 * std::f64::consts::TAU).sin_cos();
    let mut star = String::new();
    let mut fan = String::from("v 0 0 20\n");
    for index in 0..count {
        let (sine, cosine) = around(index);
        let radius = if index % 2 == 0 { 50.0 } else { 20.0 };
        star.push_str(&format!("v {} {} 0\n", radius * cosine, radius * sine));
        fan.push_str(&format!("v {} {} {}\n", 50.0 * cosine, 50.0 * sine, index % 7));
    }
    let every: Vec<String> = (1..=count).map(|index| index.to_string()).collect();
    star.push_str(&format!("f {}\n", every.join(" ")));
    let mut loose = fan.clone();
    for index in 0..count {
        fan.push_str(&format!("f 1 {} {}\n", index + 2, (index + 1) % count + 2));
        if index % 2 == 0 {
            loose.push_str(&format!("f 1 {} {}\n", index + 2, index + 3));
        }
    }
    for (name, text) in [("star", star), ("fan", fan), ("loose", loose)] {
        let started = Instant::now();
        let _ = within(Duration::from_secs(40), move || import(Kind::Obj, text.as_bytes()).unwrap().map(|found| found.report.triangles));
        println!("{name} {:?}", started.elapsed());
    }
}

#[test]
fn thin_textured_triangles_do_not_ask_for_endless_samples() {
    let mut text = String::from("mtllib a.mtl\nusemtl a\nvt 0 0\nvt 1 0\nvt 0 1\n");
    let count = 40_000;
    for index in 0..count {
        let y = index as f64 * 0.001;
        text.push_str(&format!("v 0 {y} 0\nv 200 {y} 0\nv 200 {} 0\nf -3/1 -2/2 -1/3\n", y + 0.001));
    }
    text.push_str("v 0 0 30\nv 200 0 30\nv 0 40 30\nf -3/1 -2/2 -1/3\n");
    let files = |name: &str| if name == "a.mtl" { Some(b"newmtl a\nmap_Kd a.png\n".to_vec()) } else { Some(png(1024, 1024)) };
    let raw = crate::obj::read(text.as_bytes(), &files, &mut Vec::new()).unwrap();
    let samples: f64 = crate::build::depths(&raw).into_iter().map(|depth| 4f64.powi(i32::from(depth))).sum();
    assert!(raw.triangles.len() == count + 1 && samples <= crate::build::MOST_SAMPLES, "{samples:e} samples");
}

#[test]
fn sizes_no_printer_knows_are_refused() {
    for size in [1e-30, 1e-12, 1e-6, 4e8] {
        for kind in [Kind::Stl, Kind::Obj] {
            let triangles = block([size, size, size], [0.0; 3]);
            let mut text = String::new();
            triangles.iter().flatten().for_each(|[x, y, z]| text.push_str(&format!("v {x:e} {y:e} {z:e}\n")));
            (0..12).for_each(|index| text.push_str(&format!("f {} {} {}\n", index * 3 + 1, index * 3 + 2, index * 3 + 3)));
            let bytes = if kind == Kind::Stl { binary(&triangles) } else { text.into_bytes() };
            let Some(found) = import(kind, &bytes) else { return };
            if let Ok(found) = found {
                let longest = found.report.size.into_iter().fold(0.0, f64::max);
                assert!((0.01..=20_000.0).contains(&longest), "{size:e} {kind:?} became {longest:e} mm");
            }
        }
    }
}

fn stands_alone(raw: &Raw, low: f64, high: f64) -> f64 {
    let is_inside = |corners: &[Point; 3]| corners.iter().all(|corner| (low..=high).contains(&corner[0]));
    let own = (0..raw.triangles.len()).map(|triangle| raw.corners(triangle)).filter(is_inside);
    own.map(|[a, b, c]| dot(a, cross(subtract(b, a), subtract(c, a))) / 6.0).sum()
}

#[test]
fn boxes_that_share_a_wall_stay_solid() {
    let mut raw = Raw::default();
    for at in [0.0, 10.0] {
        for corners in block([10.0; 3], [at, 0.0, 0.0]) {
            let start = raw.points.len() as u32;
            raw.points.extend(corners);
            raw.triangles.push([start, start + 1, start + 2]);
        }
    }
    let repairs = repair::repair(&mut raw);
    let mut edges = std::collections::HashMap::new();
    for [a, b, c] in &raw.triangles {
        for (from, to) in [(a, b), (b, c), (c, a)] {
            *edges.entry((from.min(to), from.max(to))).or_insert(0) += if from < to { 1 } else { -1 };
        }
    }
    assert!(edges.values().all(|sum| *sum == 0), "{repairs:?} {} triangles", raw.triangles.len());
    assert!((raw.volume() - 2000.0).abs() < 1e-9, "{}", raw.volume());
    let _ = stands_alone(&raw, 0.0, 20.0);
}

#[test]
fn faces_given_twice_for_both_sides_become_one() {
    let mut raw = Raw::default();
    for corners in block([10.0; 3], [0.0; 3]) {
        for [a, b, c] in [corners, [corners[0], corners[2], corners[1]]] {
            let start = raw.points.len() as u32;
            raw.points.extend([a, b, c]);
            raw.triangles.push([start, start + 1, start + 2]);
        }
    }
    let repairs = repair::repair(&mut raw);
    assert_eq!((raw.triangles.len(), repairs.open_holes), (12, 0), "{repairs:?}");
    assert!((raw.volume() - 1000.0).abs() < 1e-9);
}

fn two_colors() -> Option<Document> {
    let mut document = import(Kind::Stl, &binary(&block([40.0, 30.0, 20.0], [0.0; 3])))?.unwrap().document;
    let object = document.objects.values_mut().next().unwrap();
    let mut other = object.parts[0].clone();
    other.id = slicer_model::PartId("a2".into());
    other.transform.0[11] = 20.0;
    object.parts[0].color = Some(ColorId(2));
    other.color = Some(ColorId(3));
    object.parts.push(other);
    let plate = &mut document.plates[0];
    let mut slot = plate.settings.palette[0].clone();
    slot.color = Color { red: 200, green: 0, blue: 0, alpha: 255 };
    slot.feeder_place = Some(1);
    plate.settings.palette.push(slot);
    plate.settings.purge.volumes = vec![vec!["0".into(), "300".into()], vec!["300".into(), "0".into()]];
    plate.placements[0].color_map = [(ColorId(2), SlotIndex(0)), (ColorId(3), SlotIndex(1))].into();
    Some(document)
}

fn run(document: &Document, commands: Vec<slicer_editor::Command>, machines: &[Machine]) -> Document {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.run(Batch::new(Origin::Person, "step", commands)).unwrap_or_else(|error| panic!("{error:?}"));
    editor.document().clone()
}

fn cutting(point: Point, normal: Point, pins: usize) -> Cutting {
    let pins = (pins > 0).then_some(Pins { count: pins, diameter: None });
    Cutting { plane: Plane { point, normal }, pins, lay: None, names: ["Lower", "Upper", "Pin"].map(str::to_owned), new_plate: "Rest".to_owned() }
}

#[test]
fn a_piece_whose_parts_all_have_colors_can_be_cut_with_pins() {
    let (Some(document), Some((_, machines))) = (two_colors(), printer()) else { return };
    let piece = document.plates[0].placements[0].id.clone();
    let found = cut(&document, &piece, &cutting([0.0, 0.0, 10.0], [0.0, 0.0, 1.0], 2), &machines).unwrap();
    assert_eq!(found.report.pins, 2);
    let after = run(&document, found.commands, &machines);
    assert_eq!(after.objects.len(), 3);
}

#[test]
fn pins_fit_their_holes_in_a_stretched_piece() {
    let (Some(mut document), Some((_, machines))) = (two_colors(), printer()) else { return };
    for stretch in [[1.0, 1.0, 3.0], [2.5, 1.0, 1.0], [-1.0, 1.0, 2.0]] {
        for axis in [2, 0] {
            let transform = &mut document.plates[0].placements[0].transform;
            let middle = [transform.0[9], transform.0[10]];
            *transform = Transform([stretch[0], 0.0, 0.0, 0.0, stretch[1], 0.0, 0.0, 0.0, stretch[2], middle[0], middle[1], 0.0]);
            let transform = transform.clone();
            let piece = document.plates[0].placements[0].id.clone();
            let normal: Point = std::array::from_fn(|own| if own == axis { 1.0 } else { 0.0 });
            let at = [middle[0], middle[1], 10.0 * stretch[2]];
            let found = cut(&document, &piece, &cutting(at, normal, 1), &machines).unwrap();
            assert_eq!(found.report.pins, 1, "{stretch:?} {axis}");
            for half in &found.halves {
                let hole = half.parts.iter().find(|part| part.kind == PartKind::Negative).unwrap();
                let points: Vec<Point> = hole.mesh.vertices.iter().map(|vertex| crate::flat::placed(*vertex, &transform)).collect();
                let wide = |own: usize| {
                    let values = || points.iter().map(|point| point[own]);
                    values().fold(f64::NEG_INFINITY, f64::max) - values().fold(f64::INFINITY, f64::min)
                };
                for own in (0..3).filter(|own| *own != axis) {
                    assert!((wide(own) - found.report.pin_diameter - 0.3).abs() < 0.01, "{stretch:?} axis {axis}: hole {} pin {}", wide(own), found.report.pin_diameter);
                }
                assert!((wide(axis) - found.report.pin_length / 2.0 - 0.6).abs() < 0.01, "{stretch:?} {} {}", wide(axis), found.report.pin_length);
                let volume: f64 = hole.mesh.triangles.iter().map(|triangle| {
                    let [a, b, c] = triangle.map(|corner| hole.mesh.vertices[corner as usize].map(f64::from));
                    dot(a, cross(b, c)) / 6.0
                }).sum();
                assert!(volume > 0.0, "{stretch:?}: the hole is inside out");
            }
        }
    }
}

#[test]
fn a_piece_that_does_not_print_stays_so_when_cut_or_joined() {
    let (Some(mut document), Some((target, machines))) = (two_colors(), printer()) else { return };
    let mut spare = document.plates[0].placements[0].clone();
    spare.id = PlacementId("s2".into());
    spare.transform.0[9] += 60.0;
    spare.printable = false;
    document.plates[0].placements.push(spare);
    let printed = |document: &Document| document.plates.iter().flat_map(|plate| &plate.placements).filter(|placement| placement.printable).count();
    let piece = document.plates[0].placements[0].id.clone();
    let found = cut(&document, &piece, &cutting([0.0, 0.0, 10.0], [0.0, 0.0, 1.0], 0), &machines).unwrap();
    assert_eq!(printed(&run(&document, found.commands, &machines)), 2);
    for into in [Into::NewPlates, Into::Plate(document.plates[0].id.clone())] {
        let found = join(&document, &document, &into, Some(target), &machines).unwrap();
        assert_eq!(printed(&run(&document, found.commands, &machines)), 2, "{into:?}");
    }
}

#[test]
fn a_support_roll_of_the_other_file_keeps_its_color() {
    let (Some(document), Some((target, machines))) = (two_colors(), printer()) else { return };
    let mut other = document.clone();
    let settings = &mut other.plates[0].settings;
    settings.palette[1].color = Color { red: 0, green: 0, blue: 200, alpha: 255 };
    settings.process.changes.insert("enable_support".into(), SettingValue::One("1".into()));
    settings.process.changes.insert("support_interface_filament".into(), SettingValue::One("2".into()));
    let found = join(&document, &other, &Into::Plate(document.plates[0].id.clone()), Some(target), &machines).unwrap();
    let after = run(&document, found.commands, &machines);
    let plate = &after.plates[0];
    let new = after.objects.values().find(|object| object.overrides.contains_key("support_interface_filament")).expect("the piece has its own roll");
    let SettingValue::One(number) = &new.overrides["support_interface_filament"] else { panic!("one number") };
    let placement = plate.placements.iter().find(|placement| placement.object == new.id).unwrap();
    let slot = placement.color_map[&ColorId(number.parse().unwrap())];
    assert_eq!(plate.settings.palette[usize::from(slot.0)].color.blue, 200);
    let _ = Arc::strong_count(&new.parts[0].mesh);
}

#[test]
fn another_material_does_not_become_the_first_roll_of_the_plate() {
    let (Some(document), Some((_, machines))) = (two_colors(), printer()) else { return };
    let mut other = document.clone();
    let settings = &mut other.plates[0].settings;
    settings.printer.changes.insert("printer_model".into(), SettingValue::One("Some other printer".into()));
    settings.palette[1].color = Color { red: 0, green: 0, blue: 200, alpha: 255 };
    settings.palette[1].filament.changes.insert("filament_type".into(), SettingValue::Many(vec!["PETG".into()]));
    let found = join(&document, &other, &Into::Plate(document.plates[0].id.clone()), None, &machines).unwrap();
    assert!(found.carried.kept_other_printer);
    let after = run(&document, found.commands, &machines);
    let blue = after.plates[0].settings.palette.iter().find(|slot| slot.color.blue == 200).expect("the new roll");
    let kind = slicer_editor::effective(&after.profiles, &blue.filament, "filament_type").map(crate::scene::first);
    assert_eq!(kind, Some("PETG"));
}
