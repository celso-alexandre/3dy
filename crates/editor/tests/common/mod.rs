#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use slicer_editor::{Editor, Item, effective, unit_report};
use slicer_model::*;

pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.0;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    pub fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }

    pub fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }

    pub fn pick<'a, Value>(&mut self, values: &'a [Value]) -> Option<&'a Value> {
        let index = self.below(values.len());
        values.get(index)
    }
}

pub fn one(value: &str) -> SettingValue {
    SettingValue::One(value.into())
}

pub fn used(profile: &str) -> ProfileUse {
    ProfileUse { profile: ProfileId(profile.into()), changes: Settings::new() }
}

pub fn profile(kind: ProfileKind, name: &str, values: &[(&str, &str)]) -> (ProfileId, Profile) {
    let values = values.iter().map(|(key, value)| ((*key).to_owned(), one(value))).collect();
    let profile = Profile { kind, name: name.into(), source: "test".into(), source_version: "1".into(), values };
    (ProfileId(name.into()), profile)
}

pub fn color(red: u8, green: u8, blue: u8) -> Color {
    Color { red, green, blue, alpha: 255 }
}

pub fn slot(color: Color) -> PaletteSlot {
    PaletteSlot { color, name: format!("{color:?}"), feeder_place: None, filament: used("pla") }
}

pub fn volumes(colors: usize) -> Vec<Vec<String>> {
    (0..colors)
        .map(|from| {
            (0..colors).map(|to| if from == to { "0".into() } else { format!("{}", 100 * from + to) }).collect()
        })
        .collect()
}

pub const COLORS: [Color; 8] = [
    Color { red: 255, green: 255, blue: 255, alpha: 255 },
    Color { red: 0, green: 0, blue: 0, alpha: 255 },
    Color { red: 200, green: 20, blue: 20, alpha: 255 },
    Color { red: 20, green: 20, blue: 200, alpha: 255 },
    Color { red: 250, green: 250, blue: 250, alpha: 255 },
    Color { red: 10, green: 10, blue: 10, alpha: 255 },
    Color { red: 210, green: 30, blue: 25, alpha: 255 },
    Color { red: 20, green: 180, blue: 20, alpha: 255 },
];

pub fn settings(colors: usize) -> PlateSettings {
    PlateSettings {
        printer: used("kobra"),
        process: used("standard"),
        plate_type: "smooth".into(),
        palette: COLORS[..colors].iter().copied().map(slot).collect(),
        purge: Purge {
            multiplier: "1".into(),
            volumes: volumes(colors),
            into_infill: false,
            into_objects: false,
            into_support: true,
        },
    }
}

pub fn mesh(size: f32) -> Arc<Mesh> {
    Arc::new(Mesh {
        vertices: vec![[0.0, 0.0, 0.0], [size, 0.0, 0.0], [0.0, size, 0.0], [0.0, 0.0, size]],
        triangles: vec![[0, 2, 1], [0, 1, 3], [1, 2, 3], [0, 3, 2]],
    })
}

pub fn paint(text: &str) -> Arc<PartPaint> {
    let mut paint = PartPaint::default();
    paint.color.set(1, text);
    Arc::new(paint)
}

pub fn part(id: &str, size: f32, color: Option<u8>) -> Part {
    Part {
        id: PartId(id.into()),
        name: id.into(),
        kind: PartKind::Normal,
        mesh: mesh(size),
        paint: Arc::default(),
        transform: Transform::IDENTITY,
        color: color.map(ColorId),
        overrides: Settings::new(),
        source: Some(MeshSource { entry: "3D/3dmodel.model".into(), object: 1 }),
    }
}

pub fn object(id: &str, parts: Vec<Part>) -> Object {
    Object {
        id: ObjectId(id.into()),
        name: id.into(),
        color: ColorId(1),
        parts,
        overrides: Settings::new(),
        reserved_colors: Default::default(),
        source: None,
    }
}

pub fn at(x: f64) -> Transform {
    let mut transform = Transform::IDENTITY;
    transform.0[9] = x;
    transform
}

pub fn map(pairs: &[(u8, u8)]) -> BTreeMap<ColorId, SlotIndex> {
    pairs.iter().map(|(color, slot)| (ColorId(*color), SlotIndex(*slot))).collect()
}

pub fn placement(id: &str, object: &str, pairs: &[(u8, u8)]) -> Placement {
    Placement {
        id: PlacementId(id.into()),
        object: ObjectId(object.into()),
        transform: Transform::IDENTITY,
        printable: true,
        color_map: map(pairs),
    }
}

pub fn plate(id: &str, machine: Option<&str>, colors: usize, placements: Vec<Placement>) -> Plate {
    Plate {
        id: PlateId(id.into()),
        label: id.into(),
        machine: machine.map(|machine| MachineId(machine.into())),
        settings: settings(colors),
        reserved_slots: Default::default(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
        placements,
    }
}

pub fn machines() -> Vec<Machine> {
    let machine = |id: &str, model: &str, places: &[&str]| Machine {
        id: MachineId(id.into()),
        name: id.into(),
        printer_model: model.into(),
        places: places.iter().map(|place| (*place).to_owned()).collect(),
        bed: [260, 260, 260],
        nozzle: slicer_model::USUAL_NOZZLE.into(),
    };
    vec![
        machine("a1_mini", "A1 mini", &["Externo"]),
        machine("kobra_x", "Kobra X", &["Kobra 1", "Kobra 2", "Kobra 3", "Kobra 4"]),
        machine("kobra_x7", "Kobra X", &["Kobra 1", "Kobra 2", "Kobra 3", "ACE 1", "ACE 2", "ACE 3", "ACE 4"]),
    ]
}

pub const NUMBERED: [&str; 3] = ["wall_filament", "brim_filament_id", "support_filament"];

fn process(height: &str) -> [(&str, &str); 7] {
    [
        ("layer_height", height),
        ("brim_width", "0"),
        ("brim_type", "no"),
        ("wall_filament", "1"),
        ("brim_filament_id", "0"),
        ("support_filament", "0"),
        ("enable_support", "0"),
    ]
}

pub fn named(settings: &Settings, key: &str) -> Option<usize> {
    let Some(SettingValue::One(text)) = settings.get(key) else { return None };
    text.parse::<usize>().ok()?.checked_sub(1)
}

pub fn is_on(settings: &Settings, key: &str) -> Option<bool> {
    settings.get(key).map(|value| *value != one("0"))
}

pub fn kept_slots(plate: &Plate) -> BTreeSet<usize> {
    let mapped = plate.placements.iter().flat_map(|placement| placement.color_map.values());
    let named = NUMBERED.iter().filter_map(|key| named(&plate.settings.process.changes, key));
    mapped.chain(&plate.reserved_slots).map(|slot| usize::from(slot.0)).chain(named).collect()
}

pub fn used_slots(document: &Document, plate: &Plate) -> BTreeSet<usize> {
    let changes = &plate.settings.process.changes;
    let on_plate = is_on(changes, "enable_support").unwrap_or(false);
    let supports = plate
        .placements
        .iter()
        .any(|placement| is_on(&document.objects[&placement.object].overrides, "enable_support").unwrap_or(on_plate));
    let applies = |key: &&&str| !plate.placements.is_empty() && (**key != "support_filament" || supports);
    let mapped = plate.placements.iter().flat_map(|placement| placement.color_map.values());
    let named = NUMBERED.iter().filter(applies).filter_map(|key| named(changes, key));
    mapped.chain(&plate.reserved_slots).map(|slot| usize::from(slot.0)).chain(named).collect()
}

pub fn document() -> Document {
    let profiles = [
        profile(ProfileKind::Printer, "kobra", &[("printer_model", "Kobra X"), ("nozzle", "0.4")]),
        profile(ProfileKind::Printer, "mini", &[("printer_model", "A1 mini"), ("nozzle", "0.4")]),
        profile(ProfileKind::Process, "standard", &process("0.2")),
        profile(ProfileKind::Process, "fine", &process("0.1")),
        profile(ProfileKind::Filament, "pla", &[("temperature", "210"), ("flow", "1")]),
        profile(ProfileKind::Filament, "petg", &[("temperature", "240"), ("flow", "1")]),
    ];
    let objects = [
        object("o1", vec![part("t1", 10.0, None), part("t2", 5.0, Some(2))]),
        object(
            "o2",
            vec![
                part("t3", 20.0, None),
                Part { kind: PartKind::Modifier, ..part("t4", 2.0, Some(3)) },
                Part { kind: PartKind::Modifier, ..part("t6", 2.0, None) },
                Part { kind: PartKind::Negative, ..part("t7", 2.0, Some(7)) },
                Part { kind: PartKind::SupportBlocker, ..part("t5", 2.0, Some(8)) },
            ],
        ),
        object("o3", vec![part("t1", 10.0, None), part("t2", 5.0, Some(2))]),
    ];
    let mut objects = objects;
    objects[2].reserved_colors.insert(ColorId(2));
    let first = plate(
        "p1",
        Some("kobra_x"),
        4,
        vec![placement("s1", "o1", &[(1, 0), (2, 1)]), placement("s2", "o3", &[(1, 2), (2, 3)])],
    );
    let second = plate(
        "p2",
        Some("kobra_x7"),
        7,
        vec![placement("s3", "o1", &[(1, 4), (2, 5)]), placement("s4", "o2", &[(1, 6), (3, 0)])],
    );
    let mut third = plate("p3", None, 2, Vec::new());
    third.reserved_slots.insert(SlotIndex(1));
    Document {
        id: DocumentId("test".into()),
        objects: objects.into_iter().map(|object| (object.id.clone(), object)).collect(),
        profiles: profiles.into_iter().collect(),
        plates: vec![first, second, third],
        unplaced: vec![placement("s8", "o2", &[(1, 1), (3, 0)])],
        detached: vec![plate("p9", Some("kobra_x"), 3, vec![placement("s9", "o2", &[(1, 1), (3, 2)])])],
        shelf: vec![slot(COLORS[7]), slot(COLORS[2])],
        units: BTreeMap::new(),
    }
}

pub fn editor() -> Editor {
    let mut editor = Editor::new(document());
    editor.set_machines(machines());
    editor
}

pub fn plate_id(id: &str) -> PlateId {
    PlateId(id.into())
}

pub fn piece_id(id: &str) -> PlacementId {
    PlacementId(id.into())
}

pub fn find<'a>(document: &'a Document, id: &str) -> &'a Plate {
    document.plates.iter().find(|plate| plate.id.0 == id).expect("plate")
}

pub fn assert_valid(document: &Document) {
    let unique = |values: Vec<String>| {
        let distinct: BTreeSet<&String> = values.iter().collect();
        assert_eq!(distinct.len(), values.len(), "{values:?}");
    };
    let plates = || document.plates.iter().chain(&document.detached);
    unique(plates().map(|plate| plate.id.0.clone()).collect());
    let placements = || plates().flat_map(|plate| &plate.placements).chain(&document.unplaced);
    unique(placements().map(|placement| placement.id.0.clone()).collect());
    let placed: BTreeSet<&ObjectId> = placements().map(|placement| &placement.object).collect();
    let stored: BTreeSet<&ObjectId> = document.objects.keys().collect();
    assert_eq!(placed, stored);
    for (id, object) in &document.objects {
        assert_eq!(*id, object.id);
        assert!(!object.parts.is_empty());
        unique(object.parts.iter().map(|part| part.id.0.clone()).collect());
        for part in &object.parts {
            assert!(part.paint.color.painted().all(|(triangle, _)| triangle < part.mesh.triangles.len()));
        }
    }
    for placement in &document.unplaced {
        assert_colors(&document.objects[&placement.object], placement);
        assert!(placement.color_map.values().all(|slot| usize::from(slot.0) < document.shelf.len()));
    }
    let kind = |used: &ProfileUse| document.profiles.get(&used.profile).map(|profile| profile.kind);
    assert!(!document.plates.is_empty());
    for plate in plates() {
        let palette = &plate.settings.palette;
        assert_eq!(kind(&plate.settings.printer), Some(ProfileKind::Printer));
        assert_eq!(kind(&plate.settings.process), Some(ProfileKind::Process));
        assert!(palette.iter().all(|slot| kind(&slot.filament) == Some(ProfileKind::Filament)));
        assert_eq!(plate.settings.purge.volumes.len(), palette.len());
        assert!(plate.settings.purge.volumes.iter().all(|row| row.len() == palette.len()));
        assert!(kept_slots(plate).iter().all(|slot| *slot < palette.len()));
        for placement in &plate.placements {
            let object = &document.objects[&placement.object];
            assert!(placement.color_map.values().all(|slot| usize::from(slot.0) < palette.len()));
            if document.detached.contains(plate) {
                continue;
            }
            assert_colors(object, placement);
        }
    }
}

fn assert_colors(object: &Object, placement: &Placement) {
    for part in &object.parts {
        let printed = match part.kind {
            PartKind::Normal => Some(part.color.unwrap_or(object.color)),
            PartKind::Modifier => part.color,
            _ => None,
        };
        assert!(printed.is_none_or(|color| placement.color_map.contains_key(&color)));
    }
    for overrides in std::iter::once(&object.overrides).chain(object.parts.iter().map(|part| &part.overrides)) {
        let colors = NUMBERED.iter().filter_map(|key| named(overrides, key));
        colors.for_each(|color| assert!(placement.color_map.contains_key(&ColorId(color as u8 + 1))));
    }
    assert!(object.reserved_colors.iter().all(|color| placement.color_map.contains_key(color)));
}

pub fn turn(from: &Transform, degrees: f64) -> Transform {
    let (sine, cosine) = if degrees == 0.0 { (0.0, 1.0) } else { degrees.to_radians().sin_cos() };
    let mut turned = from.clone();
    for row in [0, 3, 6] {
        turned.0[row] = from.0[row] * cosine - from.0[row + 1] * sine;
        turned.0[row + 1] = from.0[row] * sine + from.0[row + 1] * cosine;
    }
    turned
}

pub fn all(document: &Document) -> impl Iterator<Item = &Placement> {
    let detached = document.detached.iter().flat_map(|plate| &plate.placements);
    document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced).chain(detached)
}

fn assert_near(first: f64, second: f64, size: f64) {
    assert!((first - second).abs() <= 1e-9 * size, "{first} {second}");
}

fn shape(transform: &Transform) -> Vec<f64> {
    let row = |index: usize| &transform.0[index * 3..index * 3 + 3];
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let grams = (0..3).flat_map(|first| (first..3).map(move |second| (first, second)));
    let mut values: Vec<f64> = grams.map(|(first, second)| dot(row(first), row(second))).collect();
    values.extend((0..3).map(|index| row(index)[2]));
    values
}

pub fn assert_linked(document: &Document) {
    let mut shapes: BTreeMap<&ObjectId, Vec<f64>> = BTreeMap::new();
    for placement in all(document) {
        let shape = shape(&placement.transform);
        let known = shapes.entry(&placement.object).or_insert_with(|| shape.clone());
        let size = shape.iter().fold(1.0_f64, |size, value| size.max(value.abs()));
        known.iter().zip(&shape).for_each(|(known, value)| assert_near(*known, *value, size));
    }
    for plate in &document.plates {
        let mut maps: BTreeMap<&ObjectId, &BTreeMap<ColorId, SlotIndex>> = BTreeMap::new();
        for placement in &plate.placements {
            assert_eq!(*maps.entry(&placement.object).or_insert(&placement.color_map), &placement.color_map);
        }
    }
}

pub fn placed(document: &Document, object: &ObjectId) -> u32 {
    let on_plates = document.plates.iter().flat_map(|plate| &plate.placements);
    on_plates.filter(|placement| placement.object == *object).count() as u32
}

pub fn placed_in_units(document: &Document, unit: &Unit, object: &ObjectId) -> u32 {
    let loose = document.plates.iter().flat_map(|plate| &plate.placements);
    let loose = loose.filter(|placement| placement.object == *object && unit.loose.contains(&placement.id)).count() as u32;
    placed(document, object) - loose
}

pub fn assert_units(document: &Document) {
    for unit in document.units.values() {
        let on_plates = || document.plates.iter().flat_map(|plate| &plate.placements);
        assert!(unit.loose.iter().all(|piece| on_plates().any(|own| own.id == *piece && unit.members.iter().any(|member| member.object == own.object))));
    }
    let mut members = Vec::new();
    for (id, unit) in &document.units {
        assert_eq!(*id, unit.id);
        let counts = unit.members.iter().map(|it| placed_in_units(document, unit, &it.object).div_ceil(it.quantity.get()));
        assert_eq!(counts.max(), Some(unit.count));
        members.extend(unit.members.iter().map(|member| member.object.clone()));
    }
    members.sort();
    assert!(members.iter().eq(document.objects.keys()));
    let reports = unit_report(document);
    assert_eq!(reports.len(), document.units.len());
    for report in reports {
        let unit = &document.units[&report.unit];
        let complete = report.members.iter().map(|it| placed_in_units(document, unit, &it.object) / it.quantity.get()).min();
        assert_eq!(complete, Some(report.complete));
        for member in &report.members {
            assert_eq!(member.placed, member.plates.iter().map(|plate| plate.placed).sum::<u32>());
            assert_eq!(member.missing, (report.count * member.quantity.get()).saturating_sub(member.placed - member.loose));
        }
    }
}

pub type Appearance = (Vec<Option<SettingValue>>, Vec<(PlacementId, BTreeMap<ColorId, Color>)>);

pub fn appearance(document: &Document, plate: &Plate) -> Appearance {
    let of = |used: &ProfileUse| {
        ["printer_model", "nozzle", "layer_height", "brim_width", "brim_type", "temperature", "flow"]
            .map(|key| effective(&document.profiles, used, key).cloned())
    };
    let settings = [&plate.settings.printer, &plate.settings.process]
        .into_iter()
        .chain(plate.settings.palette.iter().map(|slot| &slot.filament))
        .flat_map(of)
        .collect();
    let colors = |placement: &Placement| {
        let resolve = |slot: &SlotIndex| plate.settings.palette[usize::from(slot.0)].color;
        placement.color_map.iter().map(|(color, slot)| (*color, resolve(slot))).collect()
    };
    (settings, plate.placements.iter().map(|placement| (placement.id.clone(), colors(placement))).collect())
}

pub fn differences(before: &Document, after: &Document) -> BTreeSet<Item> {
    let mut items = BTreeSet::new();
    let mut check = |different: bool, item: Item| {
        if different {
            items.insert(item);
        }
    };
    let order = |document: &Document| document.plates.iter().map(|plate| plate.id.clone()).collect::<Vec<_>>();
    check(order(before) != order(after), Item::PlateOrder);
    check(before.shelf != after.shelf, Item::Shelf);
    for id in before.units.keys().chain(after.units.keys()) {
        check(before.units.get(id) != after.units.get(id), Item::Unit(id.clone()));
    }
    let plates: BTreeSet<PlateId> = order(before).into_iter().chain(order(after)).collect();
    for id in plates {
        let get = |document: &Document| document.plates.iter().find(|plate| plate.id == id).cloned();
        let (old, new) = (get(before), get(after));
        let differs = |view: fn(&Plate) -> String| old.as_ref().map(view) != new.as_ref().map(view);
        check(old.is_some() != new.is_some(), Item::Plate(id.clone()));
        check(differs(|plate| plate.label.clone()), Item::Label(id.clone()));
        let is_accepted_alike = old.as_ref().zip(new.as_ref()).is_none_or(|(old, new)| old.accepted == new.accepted);
        check(!is_accepted_alike, Item::Accepted(id.clone()));
        check(differs(|plate| format!("{:?}", plate.machine)), Item::Machine(id.clone()));
        let main = |plate: &Plate| {
            format!("{:?}{:?}{}", plate.settings.printer, plate.settings.process, plate.settings.plate_type)
        };
        check(differs(main), Item::Settings(id.clone()));
        check(
            differs(|plate| format!("{:?}{:?}", plate.settings.palette, plate.reserved_slots)),
            Item::Palette(id.clone()),
        );
        check(differs(|plate| format!("{:?}", plate.settings.purge)), Item::Purge(id.clone()));
        let pieces = |plate: &Plate| format!("{:?}", plate.placements.iter().map(|it| &it.id).collect::<Vec<_>>());
        check(differs(pieces), Item::Pieces(id.clone()));
    }
    let pieces = |document: &Document| -> BTreeMap<PlacementId, Placement> {
        let all = document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced);
        all.map(|placement| (placement.id.clone(), placement.clone())).collect()
    };
    let (old, new) = (pieces(before), pieces(after));
    for id in old.keys().chain(new.keys()) {
        let colors = |placement: Option<&Placement>| placement.map(|it| it.color_map.clone());
        let rest =
            |placement: Option<&Placement>| placement.map(|it| Placement { color_map: BTreeMap::new(), ..it.clone() });
        check(colors(old.get(id)) != colors(new.get(id)), Item::PieceColors(id.clone()));
        check(rest(old.get(id)) != rest(new.get(id)), Item::Piece(id.clone()));
    }
    let parts = |document: &Document| -> BTreeMap<(ObjectId, PartId), Part> {
        let all = document.objects.values().flat_map(|it| it.parts.iter().map(|part| (it.id.clone(), part.clone())));
        all.map(|(object, part)| ((object, part.id.clone()), part)).collect()
    };
    let (old, new) = (parts(before), parts(after));
    for key in old.keys().chain(new.keys()) {
        check(old.get(key) != new.get(key), Item::Part(key.0.clone(), key.1.clone()));
    }
    let shell = |document: &Document, id: &ObjectId| {
        document.objects.get(id).map(|object| {
            let parts: Vec<PartId> = object.parts.iter().map(|part| part.id.clone()).collect();
            (object.name.clone(), object.color, object.overrides.clone(), parts)
        })
    };
    for id in before.objects.keys().chain(after.objects.keys()) {
        check(shell(before, id) != shell(after, id), Item::Object(id.clone()));
    }
    items
}
