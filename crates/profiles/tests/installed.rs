use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{
    Color, ColorId, Document, DocumentId, MachineId, Object, ObjectId, PaletteSlot, Placement, PlacementId, Plate,
    PlateId, PlateSettings, Profile, ProfileId, ProfileKind, ProfileUse, Purge, SettingValue, Settings, SlotIndex,
    Transform,
};
use slicer_profiles::{
    A1_MINI, Catalog, Certainty, Change, DropReason, KOBRA_X, KOBRA_X_ACE, Library, NORMAL_STEP,
    RetargetError, STEP_COUNT, Surface, TEXTURED_PLATE, Target, Unknown, retarget,
};

fn catalog() -> Option<&'static Catalog> {
    static CATALOG: OnceLock<Option<Catalog>> = OnceLock::new();
    let catalog = CATALOG.get_or_init(|| {
        if std::env::var_os("SLICER_WITHOUT_APPLICATIONS").is_some() {
            return None;
        }
        Some(Catalog::installed().expect("Anycubic Slicer Next and Bambu Studio are needed; set SLICER_WITHOUT_APPLICATIONS to skip these tests"))
    });
    catalog.as_ref()
}

fn target<'a>(catalog: &'a Catalog, id: &str) -> &'a Target {
    catalog.target(&MachineId(id.to_owned())).unwrap()
}

fn one(text: &str) -> SettingValue {
    SettingValue::One(text.to_owned())
}

fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => &texts[0],
    }
}

fn settings(values: &[(&str, &str)]) -> Settings {
    values.iter().map(|(key, value)| ((*key).to_owned(), one(value))).collect()
}

struct Random(u64);

impl Random {
    fn next(&mut self, below: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % below as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.next(items.len())]
    }
}

#[derive(Default)]
struct Maker {
    profiles: BTreeMap<ProfileId, Profile>,
    objects: BTreeMap<ObjectId, Object>,
}

impl Maker {
    fn using(&mut self, kind: ProfileKind, name: &str, values: Settings, changes: Settings) -> ProfileUse {
        let profile =
            Profile { kind, name: name.to_owned(), source: "BambuStudio".into(), source_version: "02.07.01.62".into(), values };
        let (profile, frozen) = slicer_project::freeze(profile);
        self.profiles.insert(profile.clone(), frozen);
        ProfileUse { profile, changes }
    }

    fn plate(&mut self, id: &str, process: ProfileUse, printer: ProfileUse, filaments: &[(&str, &str, u8)]) -> Plate {
        let mut palette = Vec::new();
        for (index, (name, kind, shade)) in filaments.iter().enumerate() {
            let filament = self.using(ProfileKind::Filament, name, settings(&[("filament_type", kind)]), Settings::new());
            let color = Color { red: *shade, green: shade.wrapping_mul(3), blue: (index * 40) as u8, alpha: 255 };
            palette.push(PaletteSlot { color, name: (*name).to_owned(), feeder_place: None, filament });
        }
        let object = ObjectId(format!("object-{id}"));
        let made = Object {
            id: object.clone(),
            name: id.to_owned(),
            color: ColorId(1),
            parts: Vec::new(),
            overrides: settings(&[("outer_wall_speed", "77"), ("wall_loops", "4")]),
            reserved_colors: BTreeSet::new(),
            source: None,
        };
        self.objects.insert(object.clone(), made);
        let count = palette.len();
        let color_map = (0..count).map(|slot| (ColorId(slot as u8 + 1), SlotIndex(slot as u8))).collect();
        let placement = Placement {
            id: PlacementId(format!("piece-{id}")),
            object,
            transform: Transform::IDENTITY,
            printable: true,
            color_map,
        };
        let volumes =
            (0..count).map(|row| (0..count).map(|to| if row == to { "0".into() } else { "100".into() }).collect()).collect();
        Plate {
            id: PlateId(id.to_owned()),
            label: id.to_owned(),
            machine: None,
            settings: PlateSettings {
                printer,
                process,
                plate_type: "Cool Plate".into(),
                palette,
                purge: Purge {
                    multiplier: "0.7".into(),
                    volumes,
                    into_infill: false,
                    into_objects: false,
                    into_support: true,
                },
            },
            placements: vec![placement],
            reserved_slots: BTreeSet::new(),
            copied_from: Vec::new(),
            accepted: Vec::new(),
        }
    }

    fn a1(&mut self) -> ProfileUse {
        let values = settings(&[("printer_model", "Bambu Lab A1"), ("nozzle_diameter", "0.4"), ("machine_start_gcode", "M1")]);
        self.using(ProfileKind::Printer, "Bambu Lab A1 0.4 nozzle", values, settings(&[("machine_end_gcode", "M2")]))
    }

    fn document(self, plates: Vec<Plate>) -> Document {
        Document {
            id: DocumentId("document".into()),
            objects: self.objects,
            profiles: self.profiles,
            plates,
            unplaced: Vec::new(),
            detached: Vec::new(),
            shelf: Vec::new(),
            units: BTreeMap::new(),
        }
    }
}

const NORMAL_A1: [(&str, &str); 9] = [
    ("layer_height", "0.2"),
    ("wall_loops", "2"),
    ("top_shell_layers", "5"),
    ("sparse_infill_density", "15%"),
    ("sparse_infill_pattern", "grid"),
    ("enable_support", "0"),
    ("brim_type", "auto_brim"),
    ("outer_wall_speed", "200"),
    ("seam_position", "aligned"),
];

fn example(process_changes: &[(&str, &str)], filaments: &[(&str, &str, u8)]) -> Document {
    let mut maker = Maker::default();
    let printer = maker.a1();
    let process =
        maker.using(ProfileKind::Process, "0.20mm Standard @BBL A1", settings(&NORMAL_A1), settings(process_changes));
    let plate = maker.plate("plate", process, printer, filaments);
    maker.document(vec![plate])
}

fn effective<'a>(document: &'a Document, used: &'a ProfileUse, key: &str) -> &'a str {
    first(slicer_project::effective(document, used, key).unwrap_or_else(|| panic!("{key} has no value")))
}

fn apply(document: &Document, catalog: &Catalog, plate: &PlateId, target: &Target) -> Document {
    let result = retarget(document, plate, target).unwrap();
    let mut editor = Editor::new(document.clone());
    editor.set_machines(catalog.machines());
    let outcome = editor.run(Batch::new(Origin::Person, "retarget", result.commands(plate))).unwrap();
    assert_eq!(outcome.steps.len(), 1);
    editor.document().clone()
}

#[test]
fn machines_match_the_ones_at_home() {
    let Some(catalog) = catalog() else { return };
    let facts = |id| {
        let target = target(catalog, id);
        (target.machine.places.len(), target.machine.bed, target.surface, target.machine.printer_model.as_str())
    };
    assert_eq!(facts(KOBRA_X), (4, [260; 3], Surface::Smooth, "Anycubic Kobra X"));
    assert_eq!(facts(KOBRA_X_ACE), (7, [260; 3], Surface::Textured, "Anycubic Kobra X"));
    assert_eq!(facts(A1_MINI), (1, [180; 3], Surface::Textured, "Bambu Lab A1 mini"));
    assert_eq!(
        target(catalog, KOBRA_X_ACE).machine.places,
        ["Kobra 1", "Kobra 2", "Kobra 3", "ACE 1", "ACE 2", "ACE 3", "ACE 4"]
    );
    assert!(catalog.targets.iter().all(|target| target.plate_type == TEXTURED_PLATE));
    let names: BTreeSet<_> = catalog.targets.iter().map(|target| &target.machine.name).collect();
    assert_eq!(names.len(), 3);
}

#[test]
fn profiles_are_complete_and_say_where_they_come_from() {
    let Some(catalog) = catalog() else { return };
    for target in &catalog.targets {
        let printer = &target.printer;
        assert!(printer.processes.len() >= 9 && printer.filaments.len() >= 13, "{}", target.machine.id.0);
        for installed in printer.profiles() {
            let profile = &installed.profile;
            assert_eq!(slicer_project::freeze(profile.clone()), (installed.id.clone(), profile.clone()));
            assert!(["AnycubicSlicerNext/Anycubic", "BambuStudio/BBL"].contains(&profile.source.as_str()));
            assert!(!profile.source_version.is_empty() && !profile.values.contains_key("compatible_printers"));
        }
        for process in &printer.processes {
            for key in ["layer_height", "wall_loops", "brim_type", "wall_generator", "raft_layers", "support_type"] {
                assert!(process.profile.values.contains_key(key), "{key} in {}", process.profile.name);
            }
        }
        assert_eq!(first(&printer.normal_process().profile.values["layer_height"]), "0.2");
        assert!(printer.filaments.iter().any(|filament| filament.profile.name.contains("Silk")));
        assert!(printer.filaments.iter().any(|filament| filament.profile.name.contains("PETG")));
    }
}

#[test]
fn profiles_are_the_official_ones_as_the_applications_save_them() {
    let Some(catalog) = catalog() else { return };
    let printer = &target(catalog, KOBRA_X).printer;
    assert_eq!(printer.installed.profile.name, "Anycubic Kobra X 0.4 nozzle - C\u{f3}pia");
    assert_eq!(first(&printer.installed.profile.values["inherits"]), "Anycubic Kobra X 0.4 nozzle");
    assert!(first(&printer.installed.profile.values["change_filament_gcode"]).contains("ace_t_box_vector"));
    let filament = |name: &str| {
        let name = format!("{name} @Anycubic Kobra X 0.4 nozzle");
        &printer.filaments.iter().find(|filament| filament.profile.name == name).unwrap().profile.values
    };
    let saved = |values: &Settings| {
        let keys = ["nozzle_temperature", "nozzle_temperature_initial_layer", "fan_max_speed", "fan_min_speed"];
        keys.map(|key| first(&values[key]).to_owned())
    };
    assert_eq!(saved(filament("Anycubic PLA")), ["205", "220", "100", "60"]);
    assert_eq!(saved(filament("Anycubic PLA Silk")), ["230", "230", "90", "60"]);
    assert_eq!(saved(filament("Anycubic PLA Matte")), ["210", "220", "90", "60"]);
    assert_eq!(first(&filament("Anycubic PLA")["filament_retraction_length"]), "1.3");
    assert_eq!(first(&filament("Anycubic PLA")["filament_ids"]), "GFPLA");
    assert_eq!(first(&filament("Anycubic PLA-CF")["nozzle_temperature"]), "220");
    let mini = &target(catalog, A1_MINI).printer;
    for name in ["Bambu PLA Basic", "Generic PLA", "Bambu PLA Matte", "Generic PLA Silk", "Generic PETG"] {
        let name = format!("{name} @BBL A1M");
        assert!(mini.filaments.iter().any(|filament| filament.profile.name == name), "{name}");
    }
}

#[test]
fn steps_keep_the_shape_each_file_gives_its_settings() {
    let Some(catalog) = catalog() else { return };
    let listed = |value: &SettingValue| SettingValue::Many(vec![first(value).to_owned()]);
    let twice = |value: &SettingValue| SettingValue::Many(vec![first(value).to_owned(); 2]);
    let plain = |value: &SettingValue| one(first(value));
    for target in &catalog.targets {
        let printer = &target.printer;
        let normal = &printer.normal_process().profile;
        for shape in [&listed as &dyn Fn(&SettingValue) -> SettingValue, &twice, &plain] {
            let mut process = normal.clone();
            process.values.values_mut().for_each(|value| *value = shape(value));
            for step in 0..STEP_COUNT {
                let change = printer.step_change(step, &process, &Settings::new()).unwrap();
                for (key, value) in &change.set {
                    let Some(known) = process.values.get(key) else { continue };
                    let count = |value: &SettingValue| if let SettingValue::Many(texts) = value { texts.len() } else { 0 };
                    assert_eq!(count(value), count(known), "{key}");
                }
                assert_eq!(printer.step_of(&process, &change.set), Some(step));
            }
        }
    }
}

#[test]
fn steps_keep_the_shape_of_settings_only_the_plate_has() {
    let Some(catalog) = catalog() else { return };
    let count = |value: &SettingValue| if let SettingValue::Many(texts) = value { texts.len() } else { 0 };
    for target in &catalog.targets {
        let printer = &target.printer;
        let mut process = printer.normal_process().profile.clone();
        let own = printer.step_values(0).unwrap();
        process.values.retain(|key, _| !own.contains_key(key));
        for length in 0..4 {
            let shape = |value: &SettingValue| match length {
                0 => one(first(value)),
                _ => SettingValue::Many(vec![first(value).to_owned(); length]),
            };
            let mut changes: Settings = own.iter().map(|(key, value)| (key.clone(), shape(value))).collect();
            for step in (0..STEP_COUNT).rev() {
                let change = printer.step_change(step, &process, &changes).unwrap();
                assert!(change.reset.is_empty() && change.set.values().all(|value| count(value) == length));
                changes.extend(change.set);
                assert_eq!(printer.step_of(&process, &changes), Some(step));
            }
        }
    }
}

#[test]
fn steps_go_from_fast_to_pretty_around_the_normal_preset() {
    let Some(catalog) = catalog() else { return };
    for target in &catalog.targets {
        let printer = &target.printer;
        let normal = &printer.normal_process().profile;
        assert_eq!(printer.step_change(NORMAL_STEP, normal, &Settings::new()).unwrap().set, Settings::new());
        assert_eq!(printer.step_of(normal, &Settings::new()), Some(NORMAL_STEP));
        assert!(printer.step_change(STEP_COUNT, normal, &Settings::new()).is_none());
        let height = |step| first(&printer.step_values(step).unwrap()["layer_height"]).parse::<f64>().unwrap();
        assert!((1..STEP_COUNT).all(|step| height(step) < height(step - 1)));
        for process in &printer.processes {
            let mut changes = settings(&[("wall_loops", "4"), ("seam_position", "back")]);
            for step in [0, 4, 1, 3, 2, 0] {
                let change = printer.step_change(step, &process.profile, &changes).unwrap();
                changes.extend(change.set);
                change.reset.iter().for_each(|key| drop(changes.remove(key)));
                assert_eq!(printer.step_of(&process.profile, &changes), Some(step), "{}", process.profile.name);
                assert_eq!((first(&changes["wall_loops"]), first(&changes["seam_position"])), ("4", "back"));
            }
            changes.insert("layer_height".into(), one("0.13"));
            assert_eq!(printer.step_of(&process.profile, &changes), None);
        }
    }
}

#[test]
fn choices_stay_and_machine_values_change() {
    let Some(catalog) = catalog() else { return };
    let changes = [
        ("layer_height", "0.16"),
        ("wall_loops", "4"),
        ("seam_position", "back"),
        ("outer_wall_speed", "35"),
        ("raft_first_layer_expansion", "-1"),
        ("tree_support_brim_width", "8"),
        ("wipe_tower_x", "15"),
    ];
    let document = example(&changes, &[("Bambu PLA Basic @BBL A1", "PLA", 10), ("Bambu PLA Silk @BBL A1", "PLA", 200)]);
    let target = target(catalog, KOBRA_X);
    let plate = &document.plates[0].id;
    let result = retarget(&document, plate, target).unwrap();
    let after = apply(&document, catalog, plate, target);
    let settings = &after.plates[0].settings;
    assert_eq!(after.profiles[&settings.process.profile].name, "0.16mm Standard @Anycubic Kobra X 0.4 nozzle");
    let kept: BTreeSet<&str> = result.kept.iter().map(|kept| kept.key.as_str()).collect();
    assert_eq!(kept, BTreeSet::from(["top_shell_layers", "wall_loops"]));
    assert_eq!(effective(&after, &settings.process, "layer_height"), "0.16");
    assert_eq!(effective(&after, &settings.process, "outer_wall_speed"), "200");
    assert_eq!(effective(&after, &settings.process, "brim_type"), "no_brim");
    assert_eq!(effective(&after, &settings.printer, "printer_model"), "Anycubic Kobra X");
    assert!(!effective(&after, &settings.printer, "machine_end_gcode").contains("M2"));
    let dropped: BTreeMap<&str, DropReason> = result
        .changes
        .iter()
        .filter_map(|change| match change {
            Change::Dropped { key, reason, .. } => Some((key.as_str(), *reason)),
            _ => None,
        })
        .collect();
    assert_eq!(dropped["outer_wall_speed"], DropReason::MachineDependent);
    assert_eq!(dropped["raft_first_layer_expansion"], DropReason::Automatic);
    assert_eq!(dropped["tree_support_brim_width"], DropReason::ShopRule);
    assert_eq!(dropped["seam_position"], DropReason::ShopRule);
    assert_eq!(first(&settings.process.changes["tree_support_brim_width"]), "0");
    assert_eq!(first(&settings.process.changes["resolution"]), "0.05");
    assert_eq!(dropped["wipe_tower_x"], DropReason::TowerPosition);
    assert_eq!(dropped["machine_end_gcode"], DropReason::CustomGcode);
    let names: Vec<_> = settings.palette.iter().map(|slot| slot.name.as_str()).collect();
    assert_eq!(names, ["Anycubic PLA @Anycubic Kobra X 0.4 nozzle", "Anycubic PLA Silk @Anycubic Kobra X 0.4 nozzle"]);
    assert_eq!(settings.palette.iter().map(|slot| slot.feeder_place).collect::<Vec<_>>(), [Some(0), Some(1)]);
    assert_eq!((settings.purge.multiplier.as_str(), settings.purge.into_infill), ("1", false), "the Kobra X purges by itself");
    assert_eq!(result.piece_settings.iter().map(|setting| setting.key.as_str()).collect::<Vec<_>>(), ["outer_wall_speed"]);
    assert_eq!(after.objects, document.objects);
}

#[test]
fn a_mini_plate_keeps_every_choice_of_the_person() {
    let Some(catalog) = catalog() else { return };
    let changes = [("seam_position", "back"), ("ironing_type", "top"), ("brim_type", "outer_only"), ("outer_wall_speed", "35")];
    let document = example(&changes, &[("Bambu PLA Basic @BBL A1", "PLA", 10)]);
    let result = retarget(&document, &document.plates[0].id, target(catalog, A1_MINI)).unwrap();
    let kept: BTreeSet<&str> = result.kept.iter().map(|kept| kept.key.as_str()).collect();
    assert_eq!(kept, BTreeSet::from(["brim_type", "ironing_type", "seam_position"]));
    assert_eq!(result.settings.palette[0].name, "Bambu PLA Basic @BBL A1M");
}

#[test]
fn a_larger_purge_survives_and_a_smaller_one_does_not() {
    let Some(catalog) = catalog() else { return };
    let mut document = example(&[], &[("A", "PLA", 0), ("B", "PLA", 80)]);
    document.plates[0].settings.purge.volumes = vec![vec!["0".into(), "700".into()], vec!["10".into(), "0".into()]];
    let result = retarget(&document, &document.plates[0].id, target(catalog, KOBRA_X)).unwrap();
    let volumes = &result.settings.purge.volumes;
    assert_eq!(volumes[0][1], "700");
    assert!(volumes[1][0].parse::<f64>().unwrap() > 100.0);
    assert!(result.changes.contains(&Change::Purge { cells: 2, kept_larger: 1 }));
}

#[test]
fn too_many_colors_are_refused_and_missing_materials_are_reported() {
    let Some(catalog) = catalog() else { return };
    let five: Vec<(&str, &str, u8)> = (0..5).map(|shade| ("Generic PLA @BBL A1", "PLA", shade * 30)).collect();
    let document = example(&[], &five);
    let plate = &document.plates[0].id;
    let refused = retarget(&document, plate, target(catalog, KOBRA_X)).unwrap_err();
    assert_eq!(refused, RetargetError::TooManyColors { colors: 5, places: 4 });
    assert!(retarget(&document, plate, target(catalog, KOBRA_X_ACE)).is_ok());
    let nylon = example(&[], &[("Generic PA @BBL A1", "PA", 1)]);
    let result = retarget(&nylon, &nylon.plates[0].id, target(catalog, KOBRA_X)).unwrap();
    assert!(result.changes.iter().any(|change| matches!(change, Change::MaterialGuessed { .. })));
    let unknown = retarget(&nylon, &PlateId("none".into()), target(catalog, KOBRA_X));
    assert!(matches!(unknown, Err(RetargetError::UnknownPlate(_))));
}

#[test]
fn a_layer_too_thick_for_the_machine_is_limited_once() {
    let Some(catalog) = catalog() else { return };
    let document = example(&[("layer_height", "0.42")], &[("A", "PLA", 0)]);
    let plate = &document.plates[0].id;
    let target = target(catalog, A1_MINI);
    let result = retarget(&document, plate, target).unwrap();
    let limited = Change::Limited { key: "layer_height".into(), from: "0.42".into(), to: "0.28".into() };
    assert!(result.changes.contains(&limited));
    let after = apply(&document, catalog, plate, target);
    assert_eq!(retarget(&after, plate, target).unwrap().changes, []);
}

#[test]
fn another_nozzle_brings_its_own_layers_and_walls_but_keeps_what_was_chosen() {
    let Some(catalog) = catalog() else { return };
    let mut catalog = catalog.clone();
    let choice = slicer_profiles::Known::named("Anycubic Kobra X").unwrap().choice(4, "0.25");
    assert!(catalog.add_installed(std::slice::from_ref(&choice)).is_empty());
    let on_kobra = |document: &Document, id: &str| apply(document, &catalog, &document.plates[0].id.clone(), target(&catalog, id));
    let found = |document: &Document, key: &str| effective(document, &document.plates[0].settings.process, key).to_owned();
    let plain = on_kobra(&example(&[], &[("Anycubic PLA", "PLA", 0)]), KOBRA_X);
    let normal = catalog.target(&choice.id()).unwrap().printer.normal_process().profile.values.clone();
    let small = on_kobra(&plain, &choice.id().0);
    for key in ["layer_height", "initial_layer_print_height", "wall_loops", "top_shell_layers"] {
        assert_eq!(found(&small, key), first(&normal[key]), "{key}");
    }
    let mut strong = plain.clone();
    strong.plates[0].settings.process.changes.insert("wall_loops".into(), one("7"));
    assert_eq!(found(&on_kobra(&strong, &choice.id().0), "wall_loops"), "7");
    assert_eq!(found(&on_kobra(&small, KOBRA_X), "layer_height"), "0.2");
}

#[test]
fn what_the_person_changes_afterwards_is_never_undone() {
    let Some(catalog) = catalog() else { return };
    let document = example(&[], &[("A", "PLA", 0), ("B", "PLA", 90)]);
    let plate = &document.plates[0].id;
    let mut after = apply(&document, catalog, plate, target(catalog, KOBRA_X));
    let own = &mut after.plates[0].settings;
    own.process.changes.extend(settings(&[("outer_wall_speed", "40"), ("brim_type", "auto_brim"), ("wipe_tower_x", "90")]));
    own.palette[0].filament.changes.extend(settings(&[("nozzle_temperature", "215")]));
    own.purge.volumes[0][1] = "5".into();
    let result = retarget(&after, plate, target(catalog, KOBRA_X_ACE)).unwrap();
    let expected = after.plates[0].settings.clone();
    assert_eq!(first(&result.settings.process.changes["outer_wall_speed"]), "40");
    assert_eq!(effective(&after, &result.settings.process, "brim_type"), "auto_brim");
    assert_eq!(first(&result.settings.process.changes["wipe_tower_x"]), "90");
    assert_eq!(first(&result.settings.palette[0].filament.changes["nozzle_temperature"]), "215");
    assert_eq!(result.settings.purge, expected.purge);
    assert_eq!(result.changes.len(), 1, "{:?}", result.changes);
}

#[test]
fn random_plates_settle_at_once_and_leave_the_others_alone() {
    let Some(catalog) = catalog() else { return };
    let keys = ["layer_height", "wall_loops", "sparse_infill_density", "outer_wall_speed", "seam_position", "brim_type",
        "support_type", "enable_support", "support_filament", "wipe_tower_y", "resolution", "made_up_key", "ironing_type",
        "travel_speed", "tree_support_brim_width", "initial_layer_print_height", "raft_first_layer_expansion"];
    let values = ["0", "1", "2", "0.12", "0.3", "-1", "15%", "nil", "", "auto_brim", "back", "tree(auto)", "1e9", "NaN", "0,1"];
    let filaments = [("Bambu PLA Basic @BBL A1", "PLA"), ("Generic PETG", "PETG"), ("Silk (cat.3mf)", ""), ("", ""),
        ("Anycubic PLA @Anycubic Kobra X 0.4 nozzle", "PLA"), ("PLA-CF", "PLA-CF"), ("Bambu PLA Matte @BBL A1M", "PLA")];
    let printers = [("Bambu Lab A1", "0.4"), ("Anycubic Kobra X", "0.4"), ("Bambu Lab A1 mini", "0.4"), ("Bambu Lab A1 mini", "0.2"), ("", "")];
    let mut random = Random(0x2545_F491_4F6C_DD1D);
    for _ in 0..400 {
        let mut maker = Maker::default();
        let mut plates = Vec::new();
        for plate in ["first", "second", "third"] {
            let (model, nozzle) = random.pick(&printers);
            let printer = maker.using(
                ProfileKind::Printer,
                model,
                settings(&[("printer_model", model), ("nozzle_diameter", nozzle)]),
                settings(&[("machine_start_gcode", "X"), ("z_hop", "0.9")]),
            );
            let picked = |random: &mut Random| -> Settings {
                (0..random.next(9)).map(|_| ((*random.pick(&keys)).to_owned(), one(random.pick(&values)))).collect()
            };
            let (frozen, changes) = (picked(&mut random), picked(&mut random));
            let process = maker.using(ProfileKind::Process, "0.20mm Standard @BBL A1M", frozen, changes);
            let used: Vec<(&str, &str, u8)> = (0..random.next(6))
                .map(|_| {
                    let (name, kind) = random.pick(&filaments);
                    (*name, *kind, random.next(256) as u8)
                })
                .collect();
            let mut made = maker.plate(plate, process, printer, &used);
            for cell in made.settings.purge.volumes.iter_mut().flatten() {
                if random.next(4) == 0 {
                    *cell = (*random.pick(&["", "0", "700", "99999", "x"])).to_owned();
                }
            }
            for slot in &mut made.settings.palette {
                slot.feeder_place = (random.next(2) == 0).then(|| random.next(9) as u8);
            }
            plates.push(made);
        }
        let document = maker.document(plates);
        let plate = document.plates[random.next(3)].id.clone();
        let target = random.pick(&catalog.targets);
        let result = match retarget(&document, &plate, target) {
            Ok(result) => result,
            Err(RetargetError::TooManyColors { colors, places }) => {
                assert!(colors > places);
                continue;
            }
            Err(error) => panic!("{error}"),
        };
        assert_eq!(result, retarget(&document, &plate, target).unwrap());
        let mut after = document.clone();
        after.profiles.extend(result.profiles.clone());
        let changed = after.plates.iter_mut().find(|other| other.id == plate).unwrap();
        changed.settings = result.settings.clone();
        changed.machine = Some(result.machine.clone());
        let again = retarget(&after, &plate, target).unwrap();
        assert_eq!((&again.changes, &again.settings), (&Vec::new(), &result.settings));

        let edited = apply(&document, catalog, &plate, target);
        for (before, now) in document.plates.iter().zip(&edited.plates) {
            if before.id == plate {
                assert_eq!((&now.settings, &now.placements), (&result.settings, &before.placements));
            } else {
                assert_eq!(before, now);
            }
        }
        assert_eq!(document.objects, edited.objects);
        let places: Vec<u8> = result.settings.palette.iter().filter_map(|slot| slot.feeder_place).collect();
        assert_eq!(places.iter().collect::<BTreeSet<_>>().len(), places.len());
        assert!(places.iter().all(|place| usize::from(*place) < target.machine.places.len()));
    }
}

#[test]
fn original_values_are_found_or_called_unknown() {
    let Some(catalog) = catalog() else { return };
    let library = Library::installed().with_catalog(catalog);
    let preset = "0.20mm Standard @BBL A1";
    let document = example(&[("layer_height", "0.12"), ("made_up_key", "1"), ("top_shell_layers", "9")], &[("A", "PLA", 0)]);
    let used = &document.plates[0].settings.process;
    let mut profile = document.profiles[&used.profile].clone();
    profile.name = preset.into();
    profile.values.remove("layer_height");
    profile.values.remove("top_shell_layers");
    let found = library.origins(&profile, used.changes.keys());
    assert_eq!(found.preset.as_deref(), Some(preset));
    assert_eq!(first(&found.known["layer_height"].value), "0.2");
    assert_eq!(first(&found.known["top_shell_layers"].value), "5");
    assert!(!found.known["layer_height"].source.is_empty() && !found.known["layer_height"].version.is_empty());
    assert_eq!(found.unknown["made_up_key"], Unknown::NotInPreset);

    profile.name = "Somebody's own preset".into();
    let lost = library.origins(&profile, used.changes.keys());
    assert!(lost.known.is_empty() && lost.unknown.values().all(|unknown| *unknown == Unknown::PresetNotFound));
    profile.values.insert("inherits".into(), one(preset));
    assert_eq!(library.origins(&profile, used.changes.keys()).known.len(), 2);
}

#[test]
fn completing_a_document_changes_no_effective_value() {
    let Some(catalog) = catalog() else { return };
    let library = Library::installed().with_catalog(catalog);
    let mut maker = Maker::default();
    let printer = maker.a1();
    let mut partial = settings(&NORMAL_A1);
    partial.remove("layer_height");
    let process = maker.using(ProfileKind::Process, "0.20mm Standard @BBL A1", partial, settings(&[("layer_height", "0.12")]));
    let plate = maker.plate("plate", process, printer, &[("A", "PLA", 0)]);
    let document = maker.document(vec![plate]);
    let completed = library.complete(&document);
    let after = completed.apply(document.clone());
    let (old, new) = (&document.plates[0].settings.process, &after.plates[0].settings.process);
    assert_eq!(old.changes, new.changes);
    assert_eq!(effective(&after, new, "layer_height"), "0.12");
    assert_eq!(first(&after.profiles[&new.profile].values["layer_height"]), "0.2");
    assert!(matches!(completed.origins[&old.profile].known["layer_height"].certainty, Certainty::SamePreset | Certainty::SameInEveryVersion));
    assert_eq!(library.complete(&after).profiles, BTreeMap::new());
}

#[test]
fn rolls_nobody_uses_change_with_the_last_plate_of_the_old_printer() {
    let Some(catalog) = catalog() else { return };
    let mut document = example(&[], &[("Bambu PLA Basic @BBL A1", "PLA", 10)]);
    document.shelf = document.plates[0].settings.palette.clone();
    let plate = document.plates[0].id.clone();
    let after = apply(&document, catalog, &plate, target(catalog, KOBRA_X));
    let filament = &after.profiles[&after.shelf[0].filament.profile].name;
    assert_eq!(filament, "Anycubic PLA @Anycubic Kobra X 0.4 nozzle");
    let mut other = document.plates[0].clone();
    other.id = PlateId("other".into());
    document.plates.push(other);
    assert_eq!(retarget(&document, &plate, target(catalog, KOBRA_X)).unwrap().shelf, None);
}

#[test]
fn a_low_purge_of_a_roll_nobody_uses_is_ignored() {
    let Some(catalog) = catalog() else { return };
    let start = example(&[], &[("A", "PLA", 0), ("B", "PLA", 90), ("C", "PLA", 200)]);
    let mut document = apply(&start, catalog, &start.plates[0].id, target(catalog, KOBRA_X));
    document.plates[0].placements[0].color_map.remove(&ColorId(3));
    document.plates[0].settings.purge.volumes[0][2] = "5".into();
    assert_eq!(slicer_profiles::raise_low_purge(&document, &document.plates[0]), None);
    document.plates[0].settings.purge.volumes[0][1] = "5".into();
    let raised = slicer_profiles::raise_low_purge(&document, &document.plates[0]);
    let Some(slicer_editor::Command::SetPurge { change, .. }) = raised else { panic!("a raised table") };
    let volumes = change.volumes.expect("a table");
    assert!(volumes[0][1].parse::<f64>().expect("a number") > 100.0);
    assert_eq!(volumes[0][2], "5");
}

#[test]
fn a_low_purge_is_raised_once_and_only_on_the_kobra() {
    let Some(catalog) = catalog() else { return };
    let printer = &target(catalog, KOBRA_X).printer;
    let used = |id: &ProfileId| ProfileUse { profile: id.clone(), changes: Settings::new() };
    let color = |red: u8| slicer_model::Color { red, green: 255 - red, blue: 40, alpha: 255 };
    let slot = |red: u8| slicer_model::PaletteSlot { color: color(red), name: String::new(), feeder_place: None, filament: used(&printer.normal_filament().id) };
    let purge = |multiplier: &str, cell: &str| slicer_model::Purge {
        multiplier: multiplier.into(),
        volumes: vec![vec!["0".into(), cell.into()], vec![cell.into(), "0".into()]],
        into_infill: false,
        into_objects: false,
        into_support: true,
    };
    let plate = |multiplier: &str, cell: &str| slicer_model::Plate {
        id: PlateId("p".into()),
        label: String::new(),
        machine: None,
        settings: slicer_model::PlateSettings {
            printer: used(&printer.installed.id),
            process: used(&printer.normal_process().id),
            plate_type: String::new(),
            palette: vec![slot(0), slot(255)],
            purge: purge(multiplier, cell),
        },
        placements: Vec::new(),
        reserved_slots: Default::default(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
    };
    let mut document = slicer_model::Document {
        id: slicer_model::DocumentId("d".into()),
        objects: Default::default(),
        profiles: printer.profiles().map(|installed| (installed.id.clone(), installed.profile.clone())).collect(),
        plates: vec![plate("0.7", "335")],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: Default::default(),
    };
    let raise = |document: &slicer_model::Document| slicer_profiles::raise_low_purge(document, &document.plates[0]);
    for (multiplier, cell) in [("0.7", "335"), ("", "900"), ("0.7", "1500"), ("1", "20")] {
        document.plates = vec![plate(multiplier, cell)];
        let Some(slicer_editor::Command::SetPurge { change, .. }) = raise(&document) else { panic!("{multiplier} {cell}") };
        assert_eq!(change.multiplier.as_deref(), Some("1"));
        let volumes = change.volumes.expect("a table");
        assert!(volumes[0][1].parse::<f64>().expect("a number") >= cell.parse::<f64>().expect("a number"));
        document.plates[0].settings.purge.volumes = volumes;
        document.plates[0].settings.purge.multiplier = "1".into();
        assert_eq!(raise(&document), None, "{multiplier} {cell}");
    }
    let other = document.profiles.get_mut(&printer.installed.id).expect("the printer");
    other.values.insert("printer_model".into(), SettingValue::One("Bambu Lab A1 mini".into()));
    document.plates = vec![plate("0.3", "20")];
    assert_eq!(raise(&document), None);
}

#[test]
fn choices_the_file_does_not_list_as_changed_are_kept_or_reported() {
    let Some(catalog) = catalog() else { return };
    let mut document = example(&[], &[("A", "PLA", 0)]);
    let plate = document.plates[0].id.clone();
    let old = document.plates[0].settings.process.profile.clone();
    let mut profile = document.profiles.remove(&old).expect("the process");
    let chosen = [("seam_position", "back"), ("ironing_type", "top"), ("fuzzy_skin", "external")];
    profile.values.extend(settings(&chosen));
    let (id, profile) = slicer_project::freeze(profile);
    document.profiles.insert(id.clone(), profile);
    document.plates[0].settings.process.profile = id;
    for name in [KOBRA_X, A1_MINI] {
        let result = retarget(&document, &plate, target(catalog, name)).unwrap();
        for (key, value) in chosen {
            let is_kept = result.kept.iter().any(|kept| kept.key == key && first(&kept.value) == value);
            let is_dropped = result.changes.iter().any(|change| matches!(change, Change::Dropped { key: own, .. } if own == key));
            let now = result.settings.process.changes.get(key).map(first);
            assert_eq!((is_kept, is_dropped), (now == Some(value), now != Some(value)), "{name} {key}");
        }
    }
}

#[test]
fn an_unchanged_official_preset_reports_no_unlisted_choices() {
    let Some(catalog) = catalog() else { return };
    let library = Library::installed().with_catalog(catalog);
    for name in ["0.20mm Standard @BBL A1", "0.20mm Standard @BBL X1C", "0.12mm Fine @BBL A1", "0.20mm Standard @Anycubic Kobra S1 0.4 nozzle", "0.20mm Standard @Anycubic Kobra 3 0.4 nozzle"] {
        for own in [KOBRA_X, A1_MINI] {
            let target = target(catalog, own);
            let blank = Profile { kind: ProfileKind::Process, name: name.into(), source: String::new(), source_version: String::new(), values: Settings::new() };
            let origins = library.origins(&blank, target.printer.normal_process().profile.values.keys());
            let mut document = example(&[], &[("A", "PLA", 0)]);
            let values = origins.known.into_iter().map(|(key, original)| (key, original.value)).collect();
            let (id, profile) = slicer_project::freeze(Profile { values, ..blank });
            document.profiles.insert(id.clone(), profile);
            document.plates[0].settings.process = ProfileUse { profile: id, changes: Settings::new() };
            let result = retarget(&document, &document.plates[0].id, target).unwrap();
            let kept: Vec<&String> = result.kept.iter().map(|kept| &kept.key).filter(|key| slicer_profiles::intent(key) == slicer_profiles::Intent::WhenChanged).collect();
            assert!(kept.is_empty(), "{name} on {own}: {kept:?}");
            let dropped = result.changes.iter().filter(|change| matches!(change, Change::Dropped { reason: DropReason::ShopRule, .. }));
            assert_eq!(dropped.count(), 0, "{name} on {own}");
        }
    }
}
