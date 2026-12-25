use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use slicer_model::{
    Color, ColorId, Document, DocumentId, MachineId, Mesh, Object, ObjectId, PaletteSlot, Part, PartId, PartKind,
    PartPaint, Placement, PlacementId, Plate, PlateId, PlateSettings, ProfileUse, Purge, SettingValue, Settings,
    SlotIndex, Transform,
};
use slicer_profiles::{Catalog, KOBRA_X};
use slicer_project::Carried;

const BLACK: Color = Color { red: 0, green: 0, blue: 0, alpha: 255 };
const WHITE: Color = Color { red: 255, green: 255, blue: 255, alpha: 255 };

fn block([width, depth, height]: [f32; 3]) -> Mesh {
    let corner = |index: u32| {
        let side = |bit: u32, size: f32| if index >> bit & 1 == 1 { size } else { 0.0 };
        [side(0, width) - width / 2.0, side(1, depth) - depth / 2.0, side(2, height)]
    };
    let triangles = [
        [0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6],
        [1, 3, 5], [3, 7, 5],
    ];
    Mesh { vertices: (0..8).map(corner).collect(), triangles: triangles.to_vec() }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::env::args().nth(1).ok_or("usage: purge_test OUTPUT")?;
    let catalog = Catalog::installed()?;
    let target = catalog.target(&MachineId(KOBRA_X.to_owned())).ok_or("no Kobra X")?;
    let printer = &target.printer;
    let using = |id| ProfileUse { profile: id, changes: Settings::new() };
    let mut process = using(printer.normal_process().id.clone());
    process.changes = printer.house_rules.clone();
    for (key, value) in [("wipe_tower_x", "112"), ("wipe_tower_y", "142")] {
        process.changes.insert(key.to_owned(), SettingValue::One(value.to_owned()));
    }
    let filament = printer.normal_filament();
    let palette = [BLACK, WHITE].into_iter().zip(0_u8..).map(|(color, place)| PaletteSlot {
        color,
        name: filament.profile.name.clone(),
        feeder_place: Some(place),
        filament: using(filament.id.clone()),
    });
    let mut settings = PlateSettings {
        printer: using(printer.installed.id.clone()),
        process,
        plate_type: target.plate_type.to_owned(),
        palette: palette.collect(),
        purge: Purge {
            multiplier: "1".to_owned(),
            volumes: Vec::new(),
            into_infill: true,
            into_objects: false,
            into_support: false,
        },
    };
    let profiles: BTreeMap<_, _> =
        printer.profiles().map(|installed| (installed.id.clone(), installed.profile.clone())).collect();
    slicer_threemf::fill_blank_purge(&mut settings, &profiles);

    let mut objects = BTreeMap::new();
    let mut placements = Vec::new();
    for (name, slot, across, size) in [("black", 0, 114.0, [20.0, 12.0, 1.6]), ("white", 1, 140.0, [20.0, 12.0, 2.4])] {
        let id = ObjectId(name.to_owned());
        let part = Part {
            id: PartId(format!("{name}-part")),
            name: name.to_owned(),
            kind: PartKind::Normal,
            mesh: Arc::new(block(size)),
            paint: Arc::new(PartPaint::default()),
            transform: Transform::IDENTITY,
            color: None,
            overrides: Settings::new(),
            source: None,
        };
        let object = Object {
            id: id.clone(),
            name: name.to_owned(),
            color: ColorId(1),
            parts: vec![part],
            overrides: Settings::new(),
            reserved_colors: BTreeSet::new(),
            source: None,
        };
        objects.insert(id.clone(), object);
        let mut transform = Transform::IDENTITY;
        (transform.0[9], transform.0[10]) = (across, 130.0);
        placements.push(Placement {
            id: PlacementId(format!("{name}-piece")),
            object: id,
            transform,
            printable: true,
            color_map: BTreeMap::from([(ColorId(1), SlotIndex(slot))]),
        });
    }
    let used: BTreeSet<_> = [&settings.printer, &settings.process]
        .into_iter()
        .chain(settings.palette.iter().map(|slot| &slot.filament))
        .map(|used| used.profile.clone())
        .collect();
    let plate = Plate {
        id: PlateId("purge-test".to_owned()),
        label: String::new(),
        machine: Some(target.machine.id.clone()),
        settings,
        reserved_slots: BTreeSet::new(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
        placements,
    };
    let document = Document {
        id: DocumentId("purge-test".to_owned()),
        objects,
        profiles: profiles.into_iter().filter(|(id, _)| used.contains(id)).collect(),
        plates: vec![plate],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    };
    let carried = Carried::default();
    let project = |compatibility: &_| slicer_project::write(&document, compatibility, &carried);
    slicer_threemf::save(&document, None, &project, Path::new(&output))?;
    Ok(())
}
