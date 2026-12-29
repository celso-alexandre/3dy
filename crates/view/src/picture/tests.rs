use std::collections::BTreeMap;

use slicer_mcp::default_machines;
use slicer_model::{
    Color, ColorId, Document, DocumentId, Mesh, Object, Paint, PaletteSlot, Part, PartKind, PartPaint, Placement, Plate, PlateSettings, Profile,
    ProfileId, ProfileKind, ProfileUse, Purge, SettingValue, Settings, SlotIndex, Transform,
};

use super::*;

const CELLS: u32 = 20;

fn face_mesh() -> Mesh {
    let line = CELLS + 1;
    let mut vertices: Vec<[f32; 3]> = (0..line * line).map(|index| [(index % line) as f32 * 2.0, 0.0, (index / line) as f32 * 2.0]).collect();
    let mut triangles = Vec::new();
    for row in 0..CELLS {
        for column in 0..CELLS {
            let at = |column: u32, row: u32| row * line + column;
            let [a, b, c, d] = [at(column, row), at(column + 1, row), at(column + 1, row + 1), at(column, row + 1)];
            triangles.extend([[a, b, c], [a, c, d]]);
        }
    }
    let first = vertices.len() as u32;
    vertices.extend([[0.0, 0.0, 0.0], [40.0, 0.0, 0.0], [40.0, 0.0, 40.0], [0.0, 0.0, 40.0], [0.0, 30.0, 0.0], [40.0, 30.0, 0.0], [40.0, 30.0, 40.0], [0.0, 30.0, 40.0]]);
    for [a, b, c, d] in [[1, 5, 6, 2], [5, 4, 7, 6], [4, 0, 3, 7], [3, 2, 6, 7], [4, 5, 1, 0]] {
        let [a, b, c, d] = [a, b, c, d].map(|corner: u32| corner + first);
        triangles.extend([[a, b, c], [a, c, d]]);
    }
    Mesh { vertices, triangles }
}

fn used(name: &str) -> ProfileUse {
    ProfileUse { profile: ProfileId(name.to_owned()), changes: Settings::new() }
}

fn plate(name: &str, x: f64) -> Plate {
    let slot = |[red, green, blue]: Rgb| PaletteSlot { color: Color { red, green, blue, alpha: 255 }, name: String::new(), feeder_place: None, filament: used("filament") };
    let purge = Purge { multiplier: "1".to_owned(), volumes: vec![vec![String::new(); 2]; 2], into_infill: false, into_objects: false, into_support: true };
    let settings = PlateSettings {
        printer: used("printer"),
        process: used("process"),
        plate_type: String::new(),
        palette: vec![slot([240, 240, 240]), slot([200, 0, 0])],
        purge,
    };
    let placement = Placement {
        id: PlacementId(format!("{name}-piece")),
        object: ObjectId("o1".to_owned()),
        transform: Transform([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, x, 100.0, 0.0]),
        printable: true,
        color_map: BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(2), SlotIndex(1))]),
    };
    Plate { id: PlateId(name.to_owned()), label: name.to_owned(), machine: None, settings, reserved_slots: Default::default(), copied_from: Vec::new(), accepted: Vec::new(), placements: vec![placement] }
}

pub(crate) fn document() -> Document {
    let mut paint = Paint::default();
    let cell = 2 * (12 * CELLS + 8);
    [cell, cell + 1].into_iter().for_each(|triangle| paint.set(triangle as usize, "8"));
    let part = Part {
        id: PartId("t1".to_owned()),
        name: String::new(),
        kind: PartKind::Normal,
        mesh: Arc::new(face_mesh()),
        paint: Arc::new(PartPaint { color: paint, ..PartPaint::default() }),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    let object = Object { id: ObjectId("o1".to_owned()), name: String::new(), color: ColorId(1), parts: vec![part], overrides: Settings::new(), reserved_colors: Default::default(), source: None };
    let profile = |kind, name: &str, values: &[(&str, &str)]| {
        let values = values.iter().map(|(key, value)| ((*key).to_owned(), SettingValue::One((*value).to_owned()))).collect();
        (ProfileId(name.to_owned()), Profile { kind, name: name.to_owned(), source: String::new(), source_version: String::new(), values })
    };
    Document {
        id: DocumentId("d".to_owned()),
        objects: BTreeMap::from([(object.id.clone(), object)]),
        profiles: BTreeMap::from([
            profile(ProfileKind::Printer, "printer", &[("printer_model", "Anycubic Kobra X")]),
            profile(ProfileKind::Process, "process", &[]),
            profile(ProfileKind::Filament, "filament", &[]),
        ]),
        plates: vec![plate("a", 100.0), plate("b", 250.0)],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    }
}

pub(crate) fn request(subject: Subject, angles: &[&str]) -> PictureRequest {
    PictureRequest {
        document: document(),
        subject,
        angles: angles.iter().map(|angle| (*angle).to_owned()).collect(),
        zoom: None,
        marks: Vec::new(),
        layer: None,
        color_by: None,
        grid: false,
        parts: None,
        size: [480, 360],
    }
}

pub(crate) fn object() -> Subject {
    Subject::Object(ObjectId("o1".to_owned()))
}

pub(crate) fn painter() -> Painter {
    Painter::new(default_machines())
}

pub(crate) fn drawn(painter: &Painter, request: &PictureRequest) -> Drawn {
    painter.draw_with_map(request, &Control::default()).expect("a picture")
}

fn code(painter: &Painter, request: &PictureRequest) -> String {
    match painter.draw_with_map(request, &Control::default()).err() {
        Some(Refusal::Failed { code, message }) => {
            assert!(!message.starts_with("error."), "{message}");
            code
        }
        other => format!("{other:?}"),
    }
}

fn read(picture: &Picture) -> (u32, u32, Vec<u8>) {
    let mut reader = png::Decoder::new(std::io::Cursor::new(&picture.bytes)).read_info().expect("a png");
    let mut pixels = vec![0; reader.output_buffer_size().expect("a size")];
    let info = reader.next_frame(&mut pixels).expect("pixels");
    (info.width, info.height, pixels)
}

#[test]
fn a_pixel_leads_to_the_piece_and_back_to_the_same_pixel() {
    let map = drawn(&painter(), &request(object(), &["front"])).map;
    let mut checked = 0;
    for (x, y) in (0..480).step_by(16).flat_map(|x| (0..360).step_by(12).map(move |y| (f64::from(x) + 0.5, f64::from(y) + 0.5))) {
        let Some(surface) = map.at(x, y) else { continue };
        assert_eq!((&*surface.object.0, &*surface.placement.0, &*surface.part.0), ("o1", "a-piece", "t1"));
        let back = map.panels[0].camera.project(DVec3::from(surface.on_plate)).expect("in front");
        assert!((back - DVec2::new(x, y)).length() < 0.05, "{back} {x} {y}");
        assert!(surface.point[1].abs() < 1e-3 && surface.triangle < 2 * 400);
        let cell = [surface.point[0] / 2.0, surface.point[2] / 2.0].map(|place| place as usize);
        assert_eq!(surface.triangle / 2, cell[1] * 20 + cell[0]);
        checked += 1;
    }
    assert!(checked > 300);
    assert_eq!((map.at(1.0, 1.0), map.at(-1.0, 5.0), map.at(f64::NAN, 5.0), map.at(1e9, 5.0)), (None, None, None, None));
}

#[test]
fn a_small_isolated_color_is_a_numbered_spot() {
    let mut wanted = request(object(), &["front", "back"]);
    wanted.marks = vec!["spots".to_owned(), "thin".to_owned()];
    let map = drawn(&painter(), &wanted).map;
    let [spot] = &map.legend.spots[..] else { panic!("{:?}", map.legend.spots) };
    assert!((spot.square_millimeters - 4.0).abs() < 1e-3);
    assert_eq!((spot.number, spot.slot, spot.around), (1, 1, Some(0)));
    assert!((DVec3::from(spot.point) - DVec3::new(17.0, 0.0, 25.0)).length() < 1e-3);
    let [x, y] = spot.pixel.expect("seen from the front").map(f64::from);
    assert!(x < 240.0);
    let surface = map.at(x + 0.5, y + 0.5).expect("a surface");
    assert!(spot.regions.contains(&surface.region));
    assert_eq!(map.legend.not_marked, ["thin"]);
}

#[test]
fn cells_have_names_and_zoom_comes_closer_to_them() {
    let painter = painter();
    let mut wanted = request(object(), &["front"]);
    wanted.grid = true;
    wanted.marks = vec!["spots".to_owned()];
    let first = drawn(&painter, &wanted);
    assert_eq!(first.map.grid, Some([12, 9]));
    assert_eq!(first.map.cells("B2"), Some(Frame { x: 40, y: 40, width: 40, height: 40 }));
    assert_eq!(first.map.cells("C3:B2"), Some(Frame { x: 40, y: 40, width: 80, height: 80 }));
    for wrong in ["", "M1", "A10", "A0", "1A", "A1:", "A99999999999"] {
        assert_eq!(first.map.cells(wrong), None, "{wrong}");
    }
    let [x, y] = first.map.legend.spots[0].pixel.expect("visible");
    let cell = cell_name(x / 40, y / 40);
    let around = first.map.surfaces(first.map.cells(&cell).expect("a cell"));
    assert!(around.iter().any(|surface| first.map.legend.spots[0].regions.contains(&surface.region)));
    let mut closer = request(object(), &[]);
    closer.zoom = Some(format!("{} {cell}", first.id));
    let second = drawn(&painter, &closer);
    let size = |map: &PictureMap| map.surfaces(Frame { x: 0, y: 0, width: 480, height: 360 }).len();
    assert!(size(&second.map) * 4 < size(&first.map));
    assert_eq!(second.map.panels[0].angle, "front");
    closer.zoom = Some("v99 A1".to_owned());
    assert_eq!(code(&painter, &closer), "view_not_found");
    closer.zoom = Some(format!("{} Z9", first.id));
    assert_eq!(code(&painter, &closer), "bad_zoom");
}

#[test]
fn heights_and_angles_are_read_and_wrong_ones_refused() {
    let painter = painter();
    let mut wanted = request(object(), &["30,0", "-30,10", "nonsense", "top"]);
    wanted.zoom = Some("z 20..30".to_owned());
    let map = drawn(&painter, &wanted).map;
    assert_eq!(map.panels.iter().map(|panel| &*panel.angle).collect::<Vec<_>>(), ["30,0", "-30,10", "top"]);
    for (zoom, expected) in [("z 90..95", "nothing_there"), ("z 9..3", "bad_zoom"), ("z a..b", "bad_zoom"), ("closer", "bad_zoom")] {
        wanted.zoom = Some(zoom.to_owned());
        assert_eq!(code(&painter, &wanted), expected, "{zoom}");
    }
    assert_eq!(code(&painter, &request(Subject::Object(ObjectId("gone".to_owned())), &[])), "no_piece");
}

#[test]
fn all_plates_share_one_picture_and_problems_are_named() {
    let mut wanted = request(Subject::AllPlates, &[]);
    wanted.marks = vec!["problems".to_owned(), "pieces".to_owned()];
    let map = drawn(&painter(), &wanted).map;
    assert_eq!(map.panels.iter().map(|panel| &*panel.plate.0).collect::<Vec<_>>(), ["a", "b"]);
    assert_eq!(map.legend.plates.len(), 2);
    assert_eq!(map.legend.pieces.len(), 2);
    assert_eq!(map.legend.problems, [(Trouble::OutsidePlate, PlacementId("b-piece".to_owned()))]);
    for panel in &map.panels {
        let found = map.surfaces(panel.frame);
        assert!(!found.is_empty() && found.iter().all(|surface| surface.plate == panel.plate));
    }
}

#[test]
fn the_same_request_gives_the_same_bytes_and_a_cancelled_one_stops() {
    let painter = painter();
    let wanted = request(Subject::Plate(PlateId("a".to_owned())), &["iso", "top"]);
    let (first, second) = (drawn(&painter, &wanted), drawn(&painter, &wanted));
    assert_eq!(first.picture, second.picture);
    let (width, height, pixels) = read(&first.picture);
    assert_eq!((width, height), (480, 360));
    assert!(pixels.chunks_exact(3).any(|pixel| pixel[0] > 90 && pixel[1] < 60));
    let control = Control::default();
    control.cancel();
    assert_eq!(painter.draw_with_map(&wanted, &control).err(), Some(Refusal::Cancelled));
    let layer = PictureRequest { layer: Some(3), ..wanted };
    assert_eq!(painter.draw_with_map(&layer, &Control::default()).err(), Some(Refusal::NotAvailable(Feature::Slicing)));
}

#[test]
fn the_purge_tower_is_drawn_where_it_will_stand() {
    let with_tower = |is_on: &str| {
        let mut request = request(Subject::Plate(PlateId("a".to_owned())), &["top"]);
        let process = request.document.profiles.get_mut(&ProfileId("process".to_owned())).expect("a process");
        let values = [("enable_prime_tower", is_on), ("prime_tower_width", "35"), ("wipe_tower_x", "100"), ("wipe_tower_y", "115")];
        process.values.extend(values.map(|(key, value)| (key.to_owned(), SettingValue::One(value.to_owned()))));
        let Drawn { picture, map, .. } = drawn(&painter(), &request);
        let at = |x: f64, y: f64| map.panels[0].camera.project(DVec3::new(x, y, 0.0)).expect("in front");
        let places = [at(117.0, 124.0), at(117.0, 93.0)];
        let (width, _, pixels) = read(&picture);
        let channels = pixels.len() / (request.size[0] * request.size[1]) as usize;
        places.map(|place| {
            let start = (place.y as usize * width as usize + place.x as usize) * channels;
            pixels[start..start + 3].to_vec()
        })
    };
    let ([tower, bed], [no_tower, same_bed]) = (with_tower("1"), with_tower("0"));
    assert_eq!(bed, same_bed);
    assert!(tower[0] + 20 < no_tower[0], "{tower:?} {no_tower:?}");
}
