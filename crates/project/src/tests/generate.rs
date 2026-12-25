use std::collections::BTreeMap;
use std::sync::Arc;

use slicer_model::*;

use super::random::Random;
use crate::colors::used_colors;
use crate::freeze;

pub fn one(text: &str) -> SettingValue {
    SettingValue::One(text.into())
}

pub fn many(texts: &[&str]) -> SettingValue {
    SettingValue::Many(texts.iter().map(|text| (*text).into()).collect())
}

pub fn settings(pairs: &[(&str, &str)]) -> Settings {
    pairs.iter().map(|(setting, value)| ((*setting).into(), one(value))).collect()
}

pub fn color(value: u32) -> Color {
    let [_, red, green, blue] = value.to_be_bytes();
    Color { red, green, blue, alpha: 255 }
}

pub const COLORS: [u32; 8] = [0x8B5A2B, 0xFFFFFF, 0x000000, 0xFF0000, 0x1F4FA8, 0x7CB342, 0xFFD700, 0xE0A080];

pub struct Library {
    pub profiles: BTreeMap<ProfileId, Profile>,
    pub printers: Vec<ProfileId>,
    pub processes: Vec<ProfileId>,
    pub filaments: Vec<ProfileId>,
}

fn process_values(random: &mut Random) -> Settings {
    let mut values = settings(&[
        ("enable_support", "0"),
        ("enable_arc_fitting", "1"),
        ("internal_solid_infill_pattern", "zig-zag"),
        ("travel_speed", "700"),
    ]);
    values.insert("layer_height".into(), one(random.pick(&["0.08", "0.12", "0.16", "0.2", "0.24"])));
    values.insert("wall_loops".into(), one(random.pick(&["2", "3", "4"])));
    values.insert("outer_wall_speed".into(), many(&[random.pick(&["60", "120", "200"])]));
    values
}

pub fn library(random: &mut Random) -> Library {
    let mut library = Library { profiles: BTreeMap::new(), printers: vec![], processes: vec![], filaments: vec![] };
    for (kind, name) in [
        (ProfileKind::Printer, "Printer A"),
        (ProfileKind::Printer, "Printer B"),
        (ProfileKind::Process, "Fine"),
        (ProfileKind::Process, "Standard"),
        (ProfileKind::Process, "Draft"),
        (ProfileKind::Filament, "PLA Basic"),
        (ProfileKind::Filament, "PLA Silk"),
        (ProfileKind::Filament, "PETG"),
    ] {
        let values = match kind {
            ProfileKind::Printer => settings(&[("machine_start_gcode", "G28\nM104"), ("nozzle_diameter", "0.4")]),
            ProfileKind::Process => process_values(random),
            ProfileKind::Filament => {
                let mut values = settings(&[("filament_flow_ratio", "0.98")]);
                values.insert("nozzle_temperature".into(), one(random.pick(&["200", "210", "220", "235"])));
                values.insert("filament_type".into(), one(if name == "PETG" { "PETG" } else { "PLA" }));
                values
            }
        };
        let (id, profile) =
            freeze(Profile { kind, name: name.into(), source: "TEST".into(), source_version: "1".into(), values });
        library.profiles.insert(id.clone(), profile);
        match kind {
            ProfileKind::Printer => library.printers.push(id),
            ProfileKind::Process => library.processes.push(id),
            ProfileKind::Filament => library.filaments.push(id),
        }
    }
    library
}

fn paint_code(random: &mut Random, colors: u8, depth: usize) -> String {
    if depth < 3 && random.chance(25) {
        let sides = 1 + random.below(3);
        let mut code: String = (0..=sides).map(|_| paint_code(random, colors, depth + 1)).collect();
        code.push(char::from_digit((random.below(3) << 2 | sides) as u32, 16).unwrap().to_ascii_uppercase());
        return code;
    }
    match random.below(usize::from(colors) + 1) {
        0 if depth > 0 => "0".into(),
        0 | 1 => "4".into(),
        2 => "8".into(),
        state => format!("{:X}C", state - 3),
    }
}

fn paint(random: &mut Random, triangles: usize, colors: u8) -> Paint {
    let mut paint = Paint::default();
    if random.chance(70) {
        for triangle in 0..triangles {
            if random.chance(50) {
                let code = paint_code(random, colors, 0);
                paint.set(triangle, &code);
            }
        }
    }
    paint
}

pub fn mesh(random: &mut Random, triangles: usize) -> Arc<Mesh> {
    let vertices = (0..triangles + 2).map(|_| [0; 3].map(|_: i32| random.below(1000) as f32 / 8.0)).collect();
    let triangles = (0..triangles as u32).map(|first| [first, first + 1, first + 2]).collect();
    Arc::new(Mesh { vertices, triangles })
}

pub fn object(random: &mut Random, number: usize, name: &str) -> Object {
    let colors = 1 + random.below(6) as u8;
    let parts = (0..1 + random.below(3))
        .map(|part| {
            let triangles = 3 + random.below(8);
            Part {
                id: PartId(format!("part-{number}-{part}")),
                name: format!("part {}", random.below(2)),
                kind: if part > 0 && random.chance(20) { PartKind::Modifier } else { PartKind::Normal },
                mesh: mesh(random, triangles),
                paint: Arc::new(PartPaint {
                    color: paint(random, triangles, colors),
                    support: paint(random, triangles, 1),
                    finished: if number % 3 == 0 { paint(&mut Random::new((number * 31 + triangles) as u64), triangles, 1) } else { slicer_model::Paint::default() },
                    texture: (number % 4 == 1).then(|| std::sync::Arc::new(texture(number, triangles))),
                    ..PartPaint::default()
                }),
                transform: Transform::IDENTITY,
                color: random.chance(50).then(|| ColorId(1 + random.below(usize::from(colors)) as u8)),
                overrides: if random.chance(20) { settings(&[("wall_loops", "7")]) } else { Settings::new() },
                source: None,
            }
        })
        .collect();
    let mut overrides = Settings::new();
    if random.chance(25) {
        overrides.insert("sparse_infill_density".into(), one(random.pick(&["5%", "40%"])));
    }
    if random.chance(15) {
        overrides.insert("layer_height".into(), one("0.1"));
    }
    if random.chance(15) {
        overrides.insert("support_filament".into(), one(&(1 + random.below(usize::from(colors))).to_string()));
    }
    Object {
        id: ObjectId(format!("object-{number}")),
        name: name.into(),
        color: ColorId(1 + random.below(usize::from(colors)) as u8),
        parts,
        overrides,
        reserved_colors: random.chance(25).then(|| ColorId(1 + random.below(usize::from(colors) + 1) as u8)).into_iter().collect(),
        source: None,
    }
}

pub fn slot(random: &mut Random, library: &Library) -> PaletteSlot {
    let mut changes = Settings::new();
    if random.chance(30) {
        changes.insert("nozzle_temperature".into(), one(random.pick(&["205", "215", "240"])));
    }
    PaletteSlot {
        color: color(*random.pick(&COLORS)),
        name: random.pick(&["", "Brown", "White"]).to_string(),
        feeder_place: random.chance(70).then(|| random.below(7) as u8),
        filament: ProfileUse { profile: random.pick(&library.filaments).clone(), changes },
    }
}

pub fn plate_settings(random: &mut Random, library: &Library, slots: usize) -> PlateSettings {
    let mut changes = Settings::new();
    for (setting, values) in [
        ("layer_height", ["0.11", "0.13", "0.21"]),
        ("wall_loops", ["1", "5", "6"]),
        ("enable_support", ["1", "1", "0"]),
        ("travel_speed", ["300", "400", "500"]),
    ] {
        if random.chance(50) {
            changes.insert(setting.into(), one(random.pick(&values)));
        }
    }
    if random.chance(25) {
        changes.insert("support_filament".into(), one(&random.below(slots + 1).to_string()));
    }
    let cell = |random: &mut Random, from: usize, to: usize| match from == to {
        true => "0".to_string(),
        false if random.chance(10) => String::new(),
        false => (100 + random.below(500)).to_string(),
    };
    PlateSettings {
        printer: ProfileUse { profile: random.pick(&library.printers).clone(), changes: Settings::new() },
        process: ProfileUse { profile: random.pick(&library.processes).clone(), changes },
        plate_type: random.pick(&["Textured PEI Plate", "Cool Plate"]).to_string(),
        palette: (0..slots).map(|_| slot(random, library)).collect(),
        purge: Purge {
            multiplier: random.pick(&["1", "0.8"]).to_string(),
            volumes: (0..slots).map(|from| (0..slots).map(|to| cell(random, from, to)).collect()).collect(),
            into_infill: random.chance(50),
            into_objects: random.chance(50),
            into_support: random.chance(50),
        },
    }
}

pub fn place(random: &mut Random, object: &Object, slots: usize, number: &mut usize) -> Placement {
    *number += 1;
    let straight = random.chance(50);
    let color_map = used_colors(object)
        .into_iter()
        .enumerate()
        .map(|(order, color)| (color, SlotIndex(if straight { order % slots } else { random.below(slots) } as u8)))
        .collect();
    let mut transform = Transform::IDENTITY;
    transform.0[9] = random.next() as f64 / 1e17;
    transform.0[10] = random.below(200) as f64 + 0.1;
    Placement {
        id: PlacementId(format!("placement-{number}")),
        object: object.id.clone(),
        transform,
        printable: random.chance(90),
        color_map,
    }
}

pub fn document(random: &mut Random) -> Document {
    let library = library(random);
    let names = ["cat", "cat", "stand", "ring"];
    let objects: Vec<Object> = (1..=1 + random.below(5))
        .map(|number| {
            let name = *random.pick(&names);
            object(random, number, name)
        })
        .collect();
    let mut number = 0;
    let plate = |random: &mut Random, index: usize, number: &mut usize| {
        let slots = 1 + random.below(6);
        let count = if random.chance(12) { 0 } else { 1 + random.below(4) };
        Plate {
            id: PlateId(format!("plate-{index}")),
            label: random.pick(&["", "", "Fine", "Draft", "Table"]).to_string(),
            machine: random.chance(60).then(|| MachineId(random.pick(&["machine-a", "machine-b"]).to_string())),
            settings: plate_settings(random, &library, slots),
            copied_from: Vec::new(),
            accepted: Vec::new(),
            reserved_slots: random.chance(25).then(|| SlotIndex(random.below(slots) as u8)).into_iter().collect(),
            placements: (0..count)
                .map(|_| {
                    let object = random.pick(&objects).clone();
                    place(random, &object, slots, number)
                })
                .collect(),
        }
    };
    let count = 1 + random.below(5);
    let plates: Vec<Plate> = (1..=count).map(|index| plate(random, index, &mut number)).collect();
    let detached = match random.chance(25) {
        true => vec![Plate { reserved_slots: Default::default(), ..plate(random, 90, &mut number) }],
        false => vec![],
    };
    let mut unplaced = Vec::new();
    for object in &objects {
        let placed = plates.iter().flat_map(|plate| &plate.placements).any(|placement| placement.object == object.id);
        if !placed || random.chance(15) {
            unplaced.push(place(random, object, 2, &mut number));
        }
    }
    let units = units(random, &objects);
    let mut document = Document {
        id: DocumentId("document-1".into()),
        objects: objects.into_iter().map(|object| (object.id.clone(), object)).collect(),
        plates,
        unplaced,
        detached,
        shelf: (0..random.below(3)).map(|_| slot(random, &library)).collect(),
        units,
        profiles: library.profiles,
    };
    settle(&mut document);
    document
}

pub fn settle(document: &mut Document) {
    for (id, unit) in settle_units(document, &mut || panic!("every object has a unit")) {
        match unit {
            Some(unit) => document.units.insert(id, unit),
            None => document.units.remove(&id),
        };
    }
}

fn units(random: &mut Random, objects: &[Object]) -> BTreeMap<UnitId, Unit> {
    let mut units: Vec<Unit> = Vec::new();
    for (number, object) in objects.iter().enumerate() {
        let quantity = std::num::NonZeroU32::new(1 + random.below(4) as u32).unwrap();
        let member = UnitMember { object: object.id.clone(), quantity };
        if !units.is_empty() && random.chance(40) {
            let place = random.below(units.len());
            units[place].members.push(member);
        } else {
            units.push(Unit { id: UnitId(format!("u{}", number * 2 + 1)), members: vec![member], count: 0, full: Some(slicer_model::Full { extra_gap_tenths: 30, is_tight: number % 2 == 0 }), loose: Default::default(), full_plates: Default::default() });
        }
    }
    units.into_iter().map(|unit| (unit.id.clone(), unit)).collect()
}

fn texture(number: usize, triangles: usize) -> slicer_model::Texture {
    let picture = |name: &str, bytes: usize| slicer_model::KeptPicture { name: name.into(), width: 2048, height: 1024, png: (0..bytes).map(|at| (at * number) as u8).collect() };
    slicer_model::Texture { pictures: vec![picture("skin.png", 700), picture("", 41)], places: (0..triangles).map(|at| at as u8).collect(), triangles: triangles as u32, most_colors: 4 }
}
