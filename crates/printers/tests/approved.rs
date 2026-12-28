use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;

use slicer_engine::fake::{Fake, Print};
use slicer_engine::{Cache, Cancel, Limits, Locks, Original, Pictures, QuietDesk, Request, Slice, Slicer};
use slicer_model::{
    Color, ColorId, Document, DocumentId, Mesh, MachineId, Object, ObjectId, PaletteSlot, Part, PartId, PartKind, Placement, PlacementId, Plate, PlateId, PlateSettings,
    ProfileUse, Purge, Settings, SlotIndex, Transform,
};
use slicer_package::Package;
use slicer_printers::{Approved, Kind, Model, NotApproved};
use slicer_profiles::Catalog;

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!("3dy-approved-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("made");
        Self(path)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn sliced(folder: &Folder, machine: &str, colors: u8, tower: f32) -> Option<Slice> {
    let catalog = Catalog::installed().ok()?;
    let target = catalog.target(&MachineId(machine.into())).expect("a target");
    let used = |profile| ProfileUse { profile, changes: Settings::new() };
    let slot = |index: u8| PaletteSlot {
        color: Color { red: 10 * index, green: 200, blue: 90, alpha: 255 },
        name: String::new(),
        feeder_place: None,
        filament: used(target.printer.normal_filament().id.clone()),
    };
    let corner = |index: u32| [0, 1, 2].map(|axis| if index >> axis & 1 == 1 { 10.0 } else { 0.0 });
    let triangles = vec![[0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5]];
    let mesh = Arc::new(Mesh { vertices: (0..8).map(corner).collect(), triangles });
    let part = |color: u8| Part {
        id: PartId(format!("part {color}")),
        name: String::new(),
        kind: PartKind::Normal,
        mesh: Arc::clone(&mesh),
        paint: Arc::default(),
        transform: Transform([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, f64::from(color)]),
        color: Some(ColorId(color + 1)),
        overrides: Settings::new(),
        source: None,
    };
    let object = Object {
        id: ObjectId("piece".into()),
        name: "Piece".into(),
        color: ColorId(1),
        parts: (0..colors).map(part).collect(),
        overrides: Settings::new(),
        reserved_colors: BTreeSet::new(),
        source: None,
    };
    let mut transform = Transform::IDENTITY;
    (transform.0[9], transform.0[10]) = (20.0, 20.0);
    let color_map = (0..colors).map(|color| (ColorId(color + 1), SlotIndex(color))).collect();
    let count = usize::from(colors);
    let plate = Plate {
        id: PlateId("a".into()),
        label: "São Jorge".into(),
        machine: Some(target.machine.id.clone()),
        settings: PlateSettings {
            printer: used(target.printer.installed.id.clone()),
            process: used(target.printer.normal_process().id.clone()),
            plate_type: target.plate_type.into(),
            palette: (0..colors).map(slot).collect(),
            purge: Purge {
                multiplier: "1".into(),
                volumes: (0..count).map(|from| (0..count).map(|to| if from == to { "0" } else { "300" }.to_owned()).collect()).collect(),
                into_infill: false,
                into_objects: false,
                into_support: false,
            },
        },
        reserved_slots: BTreeSet::new(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
        placements: vec![Placement { id: PlacementId("p".into()), object: ObjectId("piece".into()), transform, printable: true, color_map }],
    };
    let document = Document {
        id: DocumentId("test".into()),
        objects: BTreeMap::from([(object.id.clone(), object)]),
        profiles: target.printer.profiles().map(|installed| (installed.id.clone(), installed.profile.clone())).collect(),
        plates: vec![plate],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    };
    let engine = Fake::new(Print { pieces: vec![([20.0, 20.0], [30.0, 30.0])], layers: vec![(0..colors).collect(); 40], tower: (colors > 1).then_some(([tower; 2], [tower + 30.0; 2])), height: 9.0 + f32::from(colors), ..Print::default() });
    let slicer = Slicer {
        engine: Box::new(engine),
        locks: Locks { shared: folder.0.join("lock"), others: Vec::new() },
        cache: Cache { folder: folder.0.join("cache"), limit: 1 << 30 },
        journal: None,
        limits: Limits::default(),
        quiet: QuietDesk::default(),
    };
    let request = Request { document: &document, original: Original::NeverSaved, plate: &document.plates[0].id, target };
    Some(slicer.slice(request, &Pictures::default(), &Cancel::default(), &mut |_| ()).expect("sliced"))
}

#[test]
fn a_checked_slice_becomes_exactly_what_the_printer_gets() {
    let folder = Folder::new("good");
    let Some(slice) = sliced(&folder, "kobra_x", 2, 100.0) else { return };
    let mut approved = Approved::of(&slice, Model::KobraX, &folder.0).expect("approved");
    let mut sent = Vec::new();
    approved.file.seek_to_start();
    approved.file.read_to_end(&mut sent).expect("read");
    assert_eq!(sent, Package::read(&slice.package).expect("a package").bytes("Metadata/plate_1.gcode").expect("the code"));
    assert_eq!((approved.load.kind, approved.load.bytes, approved.load.tools.len()), (Kind::Gcode, sent.len() as u64, 2));
    assert!(approved.load.name.starts_with("Sao_Jorge_3dy") && approved.load.name.ends_with(".gcode"));
    assert_eq!(Approved::of(&slice, Model::A1Mini, &folder.0).err(), Some(NotApproved::OtherPrinter));
    assert!(std::fs::read_dir(&folder.0).expect("a folder").flatten().all(|entry| !entry.file_name().to_string_lossy().contains(&approved.load.job)));
    let again = Approved::of(&slice, Model::KobraX, &folder.0).expect("approved");
    assert_ne!(again.load.job, approved.load.job);
}

trait Rewind {
    fn seek_to_start(&mut self);
}

impl Rewind for std::fs::File {
    fn seek_to_start(&mut self) {
        std::io::Seek::rewind(self).expect("back");
    }
}

#[test]
fn a_slice_with_a_problem_or_changed_on_disk_is_never_approved() {
    let folder = Folder::new("outside");
    let Some(slice) = sliced(&folder, "kobra_x", 2, 230.5) else { return };
    assert!(matches!(Approved::of(&slice, Model::KobraX, &folder.0), Err(NotApproved::StopsPrinting(_))));
    let folder = Folder::new("changed");
    let slice = sliced(&folder, "a1_mini", 1, 100.0).expect("a slice");
    assert_eq!(Approved::of(&slice, Model::A1Mini, &folder.0).expect("approved").load.kind, Kind::Package);
    let mut package = Package::read(&slice.package).expect("a package");
    let code = String::from_utf8(package.bytes("Metadata/plate_1.gcode").expect("the code")).expect("text");
    package.set("Metadata/plate_1.gcode", code.replacen("G90", "G90\nM104 S400", 1).into_bytes());
    #[cfg(unix)]
    std::fs::set_permissions(&slice.package, std::os::unix::fs::PermissionsExt::from_mode(0o600)).expect("writable");
    package.write(&slice.package).expect("written");
    let result = Approved::of(&slice, Model::A1Mini, &folder.0);
    assert!(matches!(result, Err(NotApproved::Check(_) | NotApproved::Changed)), "{result:?}");
}
