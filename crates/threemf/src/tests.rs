use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use slicer_model::exchange::{Compatibility, FileFilament, PROJECT_ENTRY};
use slicer_model::private::is_private_setting;
use slicer_model::*;
use slicer_package::{Limits, Package, paint};

use crate::settings::{ProjectFile, first, parse_color};
use crate::*;

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit.max(1) as u64) as usize
    }
}

struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NUMBER: AtomicU32 = AtomicU32::new(0);
        let name = format!("slicer-threemf-{}-{}", std::process::id(), NUMBER.fetch_add(1, Ordering::Relaxed));
        let path = std::env::temp_dir().join(name);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const HEAD: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:p=\"http://schemas.microsoft.com/3dmanufacturing/production/2015/06\" requiredextensions=\"p\">\n";

fn mesh_text(identifier: u32, size: f64, paint: &[&str]) -> String {
    let corners = [(0, 0, 0), (1, 0, 0), (0, 1, 0), (0, 0, 1)];
    let vertices: String = corners
        .iter()
        .map(|(x, y, z)| {
            let [x, y, z] = [x, y, z].map(|value| f64::from(*value) * size);
            format!("<vertex x=\"{x}\" y=\"{y}\" z=\"{z}\"/>")
        })
        .collect();
    let triangles: String = [[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]]
        .iter()
        .enumerate()
        .map(|(index, [a, b, c])| {
            let paint = paint.get(index).filter(|text| !text.is_empty());
            let paint = paint.map_or_else(String::new, |text| format!(" paint_color=\"{text}\""));
            format!("<triangle v1=\"{a}\" v2=\"{b}\" v3=\"{c}\"{paint} custom=\"{index}\"/>\n")
        })
        .collect();
    format!("  <object id=\"{identifier}\" type=\"model\" note=\"kept\"><mesh><vertices>{vertices}</vertices><triangles>{triangles}</triangles></mesh></object>\n")
}

struct Sample {
    paint: Vec<&'static str>,
    items: Vec<(u32, f64, f64)>,
    plates: Vec<(&'static str, Vec<(u32, usize)>)>,
    colors: Vec<&'static str>,
    project: Vec<(&'static str, String)>,
    object_settings: &'static str,
    extra: Vec<(&'static str, String)>,
}

impl Default for Sample {
    fn default() -> Self {
        Self {
            paint: vec!["8", "0C", "", "481"],
            items: vec![(2, 50.0, 50.0), (2, 350.0, 60.0), (4, 100.0, 100.0)],
            plates: vec![("One", vec![(2, 0), (4, 0)]), ("Two", vec![(2, 1)])],
            colors: vec!["#FFFFFF", "#000000", "#D4A840", "#B02A2A"],
            project: vec![],
            object_settings: "",
            extra: vec![],
        }
    }
}

fn texts(items: impl IntoIterator<Item = impl std::fmt::Display>) -> String {
    let items: Vec<String> = items.into_iter().map(|item| format!("\"{item}\"")).collect();
    format!("[{}]", items.join(","))
}

impl Sample {
    fn package(&self) -> Package {
        let mut package = Package::new();
        let mut set = |name: &str, text: String| package.set(name, text.into_bytes());
        set("[Content_Types].xml", "<Types><Default Extension=\"model\" ContentType=\"m\"/><Default Extension=\"odd\" ContentType=\"o\"/></Types>".into());
        set("_rels/.rels", "<Relationships><Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/></Relationships>".into());
        let external =
            format!("{HEAD}<resources>\n{}{}</resources><build/></model>", mesh_text(1, 10.0, &self.paint), mesh_text(3, 20.0, &[]));
        set("3D/Objects/a.model", external);
        let items: String = self
            .items
            .iter()
            .map(|(object, x, y)| format!("  <item objectid=\"{object}\" transform=\"1 0 0 0 1 0 0 0 1 {x} {y} 0\" printable=\"1\" odd=\"1\"/>\n"))
            .collect();
        set(
            "3D/3dmodel.model",
            format!(
                "{HEAD} <metadata name=\"Application\">BambuStudio-02.08.02.61</metadata>\n <metadata name=\"Strange\">kept</metadata>\n <resources>\n\
                  <object id=\"2\" type=\"model\"><components><component p:path=\"/3D/Objects/a.model\" objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 0 0 0\"/></components></object>\n\
                  <object id=\"4\" type=\"model\"><components><component p:path=\"/3D/Objects/a.model\" objectid=\"3\" transform=\"1 0 0 0 1 0 0 0 1 0 0 0\"/><component p:path=\"/3D/Objects/a.model\" objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 30 0 0\"/></components></object>\n\
                 </resources>\n <build>\n{items} </build>\n <later:thing xmlns:later=\"l\"/>\n</model>\n"
            ),
        );
        let plates: String = self
            .plates
            .iter()
            .enumerate()
            .map(|(index, (label, instances))| {
                let instances: String = instances
                    .iter()
                    .map(|(object, instance)| {
                        format!("<model_instance><metadata key=\"object_id\" value=\"{object}\"/><metadata key=\"instance_id\" value=\"{instance}\"/><metadata key=\"identify_id\" value=\"{}\"/></model_instance>", object * 100 + *instance as u32)
                    })
                    .collect();
                format!("  <plate><metadata key=\"plater_id\" value=\"{}\"/><metadata key=\"plater_name\" value=\"{label}\"/><metadata key=\"future\" value=\"{index}\"/>{instances}</plate>\n", index + 1)
            })
            .collect();
        set(
            "Metadata/model_settings.config",
            format!(
                "<config>\n  <object id=\"2\"><metadata key=\"name\" value=\"First &amp; only\"/><metadata key=\"extruder\" value=\"1\"/>{}<part id=\"1\" subtype=\"normal_part\"><metadata key=\"name\" value=\"a\"/><strange/></part></object>\n\
                  <object id=\"4\"><metadata key=\"name\" value=\"Second\"/><metadata key=\"extruder\" value=\"4\"/><part id=\"3\" subtype=\"normal_part\"><metadata key=\"name\" value=\"b\"/></part><part id=\"1\" subtype=\"negative_part\"><metadata key=\"name\" value=\"c\"/></part></object>\n{plates}\
                  <assemble><assemble_item object_id=\"2\" instance_id=\"1\" transform=\"1\"/><assemble_item object_id=\"4\" instance_id=\"0\" transform=\"1\"/></assemble>\n</config>",
                self.object_settings
            ),
        );
        let count = self.colors.len();
        let matrix: Vec<u32> = (0..count * count).map(|cell| if cell / count == cell % count { 0 } else { 100 + cell as u32 }).collect();
        let mut project = vec![
            ("printable_area", texts(["0x0", "250x0", "250x250", "0x250"])),
            ("printer_model", "\"Sample\"".into()),
            ("printer_settings_id", "\"Sample printer\"".into()),
            ("nozzle_volume", texts([79])),
            ("print_settings_id", "\"Fine\"".into()),
            ("filament_settings_id", texts((0..count).map(|index| format!("PLA {index}")))),
            ("filament_colour", texts(&self.colors)),
            ("filament_type", texts(vec!["PLA"; count])),
            ("nozzle_temperature", texts((0..count).map(|index| 200 + index))),
            ("filament_flow_ratio", texts(["0.98"])),
            ("flush_volumes_matrix", texts(matrix)),
            ("flush_multiplier", texts([1])),
            ("different_settings_to_system", texts(["wall_loops".to_string()].into_iter().chain(vec![String::new(); count + 1]))),
            ("wall_loops", "\"4\"".into()),
            ("layer_height", "\"0.2\"".into()),
            ("sparse_infill_density", "\"15%\"".into()),
            ("curr_bed_type", "\"Textured PEI Plate\"".into()),
            ("wipe_tower_x", texts([165, 170])),
            ("wipe_tower_y", texts([220, 221])),
            ("strange_setting", "\"kept\"".into()),
        ];
        for (key, value) in &self.project {
            project.retain(|(known, _)| known != key);
            project.push((key, value.clone()));
        }
        let project: Vec<String> = project.iter().map(|(key, value)| format!("\"{key}\": {value}")).collect();
        set("Metadata/project_settings.config", format!("{{{}}}", project.join(",\n")));
        set("Metadata/unknown.bin", "\u{1}\u{2}unknown".into());
        for (name, text) in &self.extra {
            set(name, text.clone());
        }
        package
    }

    fn load(&self) -> Loaded {
        load(self.package()).unwrap()
    }
}

fn write(document: &Document, source: Option<&Source>) -> Result<(Package, Saved), SaveError> {
    let folder = Folder::new();
    let path = folder.file("saved.3mf");
    let saved = save(document, source, &|_| b"{}".to_vec(), &path)?;
    Ok((Package::read(&path).unwrap(), saved))
}

fn text(package: &Package, entry: &str) -> String {
    String::from_utf8(package.bytes(entry).unwrap()).unwrap()
}

type Look = Vec<(String, Vec<(String, [i64; 3], Vec<String>, Vec<String>)>)>;

fn color_name(document: &Document, plate: &Plate, slot: SlotIndex) -> String {
    let slot = &plate.settings.palette[usize::from(slot.0)];
    let color = slot.color;
    let profile = &document.profiles[&slot.filament.profile];
    let temperature = slot.filament.changes.get("nozzle_temperature").or(profile.values.get("nozzle_temperature"));
    format!("{:02X}{:02X}{:02X} {}", color.red, color.green, color.blue, temperature.map_or("", first))
}

fn look(document: &Document) -> Look {
    let mut result = Vec::new();
    for plate in &document.plates {
        let mut pieces = Vec::new();
        for placement in &plate.placements {
            let object = &document.objects[&placement.object];
            let name = |color: u8| {
                placement.color_map.get(&ColorId(color)).map_or("missing".into(), |slot| color_name(document, plate, *slot))
            };
            let mut leaves = Vec::new();
            for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
                let base = part.color.unwrap_or(object.color).0;
                for triangle in 0..part.mesh.triangles.len() {
                    let tree = paint::decode(part.paint.color.get(triangle)).unwrap();
                    let nodes = if tree.nodes().is_empty() { vec![paint::Node::Leaf(0)] } else { tree.nodes().to_vec() };
                    leaves.extend(nodes.iter().map(|node| match node {
                        paint::Node::Leaf(state) => name(if *state == 0 { base } else { *state }),
                        split => format!("{split:?}"),
                    }));
                }
            }
            let settings: BTreeMap<_, _> = plate
                .settings
                .process
                .changes
                .iter()
                .filter(|(key, _)| keys::is_object_capable(key))
                .chain(&object.overrides)
                .collect();
            let settings = settings.into_iter().map(|(key, value)| format!("{key}={}", first(value))).collect();
            let place = [9, 10, 11].map(|index| (placement.transform.0[index] * 1e6).round() as i64);
            pieces.push((object.name.clone(), place, leaves, settings));
        }
        pieces.sort();
        result.push((plate.label.clone(), pieces));
    }
    result
}

fn settle_all(document: &mut Document) {
    let mut number = 0;
    let settled = settle_units(document, &mut || {
        number += 1;
        UnitId(format!("u{number}"))
    });
    for (id, unit) in settled {
        document.units.extend(unit.map(|unit| (id, unit)));
    }
}

fn recolor(document: &mut Document, plate: usize, slot: usize, color: &str) {
    let settings = &mut document.plates[plate].settings;
    settings.palette[slot].color = parse_color(color).unwrap();
    for index in 0..settings.palette.len() {
        settings.purge.volumes[slot][index].clear();
        settings.purge.volumes[index][slot].clear();
    }
}

#[test]
fn plates_become_independent_copies_with_their_own_palette() {
    let loaded = Sample::default().load();
    assert_eq!(loaded.warnings, []);
    let document = &loaded.document;
    let [one, two] = document.plates.as_slice() else { panic!() };
    assert_eq!((one.label.as_str(), two.label.as_str()), ("One", "Two"));
    assert_eq!((one.settings.palette.len(), two.settings.palette.len()), (4, 3));
    assert_eq!(two.placements[0].transform.0[9..], [50.0, 60.0, 0.0]);
    assert_eq!(two.settings.purge.volumes[1], ["104", "0", "106"]);
    assert_eq!(first(&two.settings.process.changes["wipe_tower_x"]), "170");
    assert_eq!(first(&two.settings.process.changes["wall_loops"]), "4");
    let second = &document.objects[&one.placements[1].object];
    assert_eq!(second.parts[1].kind, PartKind::Negative);
    assert_eq!(one.placements[1].color_map, BTreeMap::from([(ColorId(4), SlotIndex(3))]));
    let meshes: Vec<_> = document.objects.values().flat_map(|object| &object.parts).map(|part| &part.mesh).collect();
    assert_eq!(meshes.iter().filter(|mesh| Arc::ptr_eq(mesh, &document.objects[&two.placements[0].object].parts[0].mesh)).count(), 2);
}

#[test]
fn an_untouched_save_is_byte_identical() {
    let folder = Folder::new();
    let (original, saved) = (folder.file("a.3mf"), folder.file("b.3mf"));
    Sample::default().package().write(&original).unwrap();
    let loaded = load(Package::read(&original).unwrap()).unwrap();
    let result = save(&loaded.document, Some(&loaded.source), &|_| panic!("not called"), &saved).unwrap();
    assert_eq!(result.compatibility, None);
    assert_eq!(std::fs::read(original).unwrap(), std::fs::read(saved).unwrap());
}

#[test]
fn a_new_label_changes_only_what_it_must() {
    let sample = Sample { extra: vec![("Metadata/plate_1.gcode", "G1".into()), ("Metadata/filament_sequence.json", "{\"plate_3\": {}}".into())], ..Sample::default() };
    let mut loaded = sample.load();
    loaded.document.plates[1].label = "New <name>".into();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let before = sample.package();
    let tag = format!("\n <metadata name=\"threedy\">{}</metadata>", env!("CARGO_PKG_VERSION"));
    assert_eq!(text(&package, "3D/3dmodel.model").replacen(&tag, "", 1), text(&before, "3D/3dmodel.model"));
    for entry in ["3D/Objects/a.model", "Metadata/project_settings.config", "Metadata/unknown.bin", "Metadata/plate_1.gcode", "Metadata/filament_sequence.json"] {
        assert_eq!(package.bytes(entry).unwrap(), before.bytes(entry).unwrap(), "{entry}");
    }
    let config = text(&package, "Metadata/model_settings.config");
    assert!(config.contains("value=\"New &lt;name&gt;\""));
    assert!(config.contains("<strange/>") && config.contains("key=\"future\" value=\"1\""));
    let again = load(package).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
}

#[test]
fn recoloring_one_plate_splits_the_shared_object() {
    let mut loaded = Sample::default().load();
    let before = look(&loaded.document);
    recolor(&mut loaded.document, 1, 1, "#0000FF");
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package.clone()).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
    assert_eq!(look(&again.document)[0], before[0]);
    let project = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    assert_eq!(project.list("filament_colour"), ["#FFFFFF", "#000000", "#D4A840", "#B02A2A", "#0000FF"]);
    assert_eq!(project.list("nozzle_temperature"), ["200", "201", "202", "203", "201"]);
    assert_eq!(project.text("strange_setting").as_deref(), Some("kept"));
    let rows = project.purge_rows().unwrap();
    assert_eq!((rows[0][4].as_str(), rows[4][0].as_str(), rows[0][1].as_str()), ("351", "740", "101"));
    assert!(rows.iter().flatten().all(|cell| !cell.is_empty()));
    let compatibility = saved.compatibility.unwrap();
    assert_eq!(compatibility.plates[1].palette, [1, 5, 3].map(FileFilament));
    let tokens: Vec<_> = compatibility.objects.iter().map(|object| &object.token).collect();
    assert_eq!(tokens.len(), 3);
    assert!(tokens.iter().all(|token| tokens.iter().filter(|other| other == &token).count() == 1));
    let original = Sample::default().package();
    assert_eq!(package.bytes("3D/Objects/a.model").unwrap(), original.bytes("3D/Objects/a.model").unwrap());
    let copy = package.entries().find(|entry| entry.contains("/object_")).unwrap().to_string();
    let model = text(&package, &copy);
    assert_eq!((model.matches("note=\"kept\"").count(), model.matches("custom=\"2\"").count()), (1, 1));
    assert!(text(&package, "3D/_rels/3dmodel.model.rels").contains(&format!("Target=\"/{copy}\"")));
    assert!(text(&package, "3D/3dmodel.model").contains("<later:thing"));
}

#[test]
fn evidence_of_a_reload_equals_what_was_written() {
    let sample = Sample { object_settings: "<metadata key=\"support_filament\" value=\"3\"/><metadata key=\"enable_support\" value=\"1\"/>", ..Sample::default() };
    let mut loaded = sample.load();
    recolor(&mut loaded.document, 0, 0, "#123456");
    loaded.document.plates[0].settings.process.changes.insert("layer_height".into(), SettingValue::One("0.12".into()));
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let written: Compatibility = saved.compatibility.unwrap();
    let found = load(package).unwrap().evidence;
    assert_eq!(found.filaments, written.filaments);
    assert_eq!(found.project, written.project);
    for (found, written) in found.plates.iter().zip(&written.plates) {
        assert_eq!((found.index, &found.settings), (written.index, &written.settings));
    }
    assert_eq!(found.objects.len(), written.objects.len());
    for written in &written.objects {
        let found = found.objects.iter().find(|found| found.token.as_ref() == Some(&written.token)).unwrap();
        assert_eq!((&found.settings, &found.parts), (&written.settings, &written.parts));
        assert!(found.colors.values().all(|filament| written.colors.values().any(|other| other == filament)));
        assert_eq!(first(&written.settings["layer_height"]), if written.plate.as_ref() == Some(&loaded.document.plates[0].id) { "0.12" } else { "0.2" });
    }
}

#[test]
fn settings_of_one_plate_reach_only_its_own_objects() {
    let mut loaded = Sample::default().load();
    loaded.document.plates[1].settings.process.changes.insert("sparse_infill_density".into(), SettingValue::One("40%".into()));
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let project = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    assert_eq!(project.text("sparse_infill_density").as_deref(), Some("15%"));
    for object in saved.compatibility.unwrap().objects {
        let expected = if object.plate.as_ref() == Some(&loaded.document.plates[1].id) { "40%" } else { "15%" };
        assert_eq!(first(&object.settings["sparse_infill_density"]), expected);
        assert_eq!(first(&object.settings["wall_loops"]), "4");
    }
}

#[test]
fn a_color_merge_writes_one_filament() {
    let mut loaded = Sample::default().load();
    let plate = &mut loaded.document.plates[1];
    plate.placements[0].color_map.insert(ColorId(3), SlotIndex(1));
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
    assert_eq!(again.document.plates[1].settings.palette.len(), 2);
}

#[test]
fn removed_plates_and_objects_leave_no_dangling_references() {
    let sample = Sample {
        extra: vec![
            ("Metadata/plate_1.png", "one".into()),
            ("Metadata/plate_2.png", "two".into()),
            ("Metadata/plate_2.gcode", "G2".into()),
            ("Metadata/layer_heights_profile.txt", "object_id=1|0;0.2;1;0.2;2;0.2\nobject_id=2|0;0.1;1;0.1;2;0.1\n".into()),
            ("Metadata/layer_config_ranges.xml", "<objects>\n <object id=\"1\">\n  <range min_z=\"1\" max_z=\"2\">\n   <option opt_key=\"extruder\">3</option>\n  </range>\n </object>\n</objects>".into()),
            ("Metadata/custom_gcode_per_layer.xml", "<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"2\"/>\n<layer top_z=\"1\" type=\"2\" extruder=\"3\" color=\"#D4A840\"/>\n</plate>\n<plate><plate_info id=\"9\"/></plate>\n</custom_gcodes_per_layer>".into()),
        ],
        ..Sample::default()
    };
    let mut loaded = sample.load();
    loaded.document.plates.remove(0);
    let gone = loaded.document.objects.values().find(|object| object.name == "Second").unwrap().id.clone();
    loaded.document.objects.remove(&gone);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(text(&package, "Metadata/plate_1.png"), "two");
    assert!(!package.contains("Metadata/plate_2.png") && !package.contains("Metadata/plate_2.gcode"));
    let config = text(&package, "Metadata/model_settings.config");
    assert_eq!(config.matches("<assemble_item").count(), 1);
    assert!(config.contains("<assemble_item object_id=\"2\" instance_id=\"0\""), "{config}");
    assert_eq!(text(&package, "Metadata/layer_heights_profile.txt"), "object_id=1|0;0.2;1;0.2;2;0.2\n");
    let filaments = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap().filaments;
    assert_eq!(filaments, 3);
    let changes = text(&package, "Metadata/custom_gcode_per_layer.xml");
    assert!(changes.contains("<plate_info id=\"1\"/>") && changes.contains("<plate_info id=\"9\"/>"));
    let again = load(package).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
    assert_eq!(again.document.plates[0].placements[0].transform.0[9..11], [50.0, 60.0]);
}

#[test]
fn height_ranges_and_layer_changes_follow_the_new_numbers() {
    let sample = Sample {
        paint: vec![],
        plates: vec![("One", vec![(2, 0), (4, 0)]), ("Two", vec![(2, 1)])],
        extra: vec![
            ("Metadata/layer_config_ranges.xml", "<objects><object id=\"2\"><range min_z=\"1\" max_z=\"2\"><option opt_key=\"extruder\">3</option></range></object></objects>".into()),
            ("Metadata/custom_gcode_per_layer.xml", "<custom_gcodes_per_layer><plate><plate_info id=\"2\"/><layer top_z=\"1\" type=\"2\" extruder=\"2\" color=\"#000000\"/></plate></custom_gcodes_per_layer>".into()),
        ],
        ..Sample::default()
    };
    let mut loaded = sample.load();
    assert_eq!(loaded.document.plates[0].settings.palette.len(), 3);
    assert_eq!(loaded.document.plates[1].settings.palette.len(), 2);
    recolor(&mut loaded.document, 1, 1, "#00FF00");
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let changes = text(&package, "Metadata/custom_gcode_per_layer.xml");
    assert!(changes.contains("extruder=\"2\" color=\"#00FF00\""), "{changes}");
    assert!(text(&package, "Metadata/layer_config_ranges.xml").contains(">3<"));
    recolor(&mut loaded.document, 0, 1, "#0000FF");
    loaded.document.plates.swap(0, 1);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(text(&package, "Metadata/custom_gcode_per_layer.xml").contains("<plate_info id=\"1\"/>"));
    let project = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    let ranges = text(&package, "Metadata/layer_config_ranges.xml");
    let number: usize = ranges.split("\"extruder\">").nth(1).unwrap().split('<').next().unwrap().parse().unwrap();
    assert_eq!(project.list("filament_colour")[number - 1], "#0000FF");
}

#[test]
fn unused_filaments_stay_on_the_shelf_and_in_the_file() {
    let sample = Sample { paint: vec![], ..Sample::default() };
    let mut loaded = sample.load();
    assert_eq!(loaded.document.shelf.len(), 2);
    loaded.document.plates[0].label.push('!');
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(load(package).unwrap().document.shelf, loaded.document.shelf);
    loaded.document.shelf.remove(0);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package).unwrap().document;
    assert_eq!(again.shelf, loaded.document.shelf);
    assert_eq!(look(&again), look(&loaded.document));
}

fn many_colors(count: usize) -> Vec<&'static str> {
    (0..count).map(|index| &*Box::leak(format!("#{:06X}", index * 4099 + 17).into_boxed_str())).collect()
}

#[test]
fn the_file_limit_is_checked_for_all_plates_together() {
    let paint: Vec<&str> = vec!["8", "4", "0C", "1C"];
    let sample = Sample { paint, colors: many_colors(32), ..Sample::default() };
    let mut loaded = sample.load();
    recolor(&mut loaded.document, 1, 0, "#FEDCBA");
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(saved.warnings.iter().any(|warning| matches!(warning, Warning::ShelfNotWritten { .. })));
    assert_eq!(look(&load(package).unwrap().document), look(&loaded.document));

    let template = loaded.document.plates[0].clone();
    for copy in 0..9u8 {
        let mut plate = template.clone();
        plate.id = PlateId(format!("copy {copy}"));
        for (index, placement) in plate.placements.iter_mut().enumerate() {
            placement.id = PlacementId(format!("copy {copy} {index}"));
        }
        for (slot, entry) in plate.settings.palette.iter_mut().enumerate() {
            entry.color = Color { red: copy, green: slot as u8, blue: 200, alpha: 255 };
        }
        loaded.document.plates.push(plate);
    }
    match write(&loaded.document, Some(&loaded.source)) {
        Err(SaveError::TooManyFilaments { needed, limit: 32 }) => assert!(needed > 32),
        other => panic!("{:?}", other.map(|(_, saved)| saved.warnings)),
    }
}

#[test]
fn a_document_without_a_file_can_be_saved() {
    let mut loaded = Sample::default().load();
    for object in loaded.document.objects.values_mut() {
        object.source = None;
        object.parts.iter_mut().for_each(|part| part.source = None);
    }
    let (package, _) = write(&loaded.document, None).unwrap();
    let again = load(package.clone()).unwrap();
    assert_eq!(again.warnings, []);
    assert_eq!(look(&again.document), look(&loaded.document));
    let settings = &again.document.plates[1].settings;
    assert_eq!(settings.purge, loaded.document.plates[1].settings.purge);
    assert_eq!(settings.plate_type, "Textured PEI Plate");
    assert!(package.contains(PROJECT_ENTRY) && text(&package, "_rels/.rels").contains("mustpreserve"));
}

#[test]
fn a_plain_model_gains_plates_and_keeps_its_markup() {
    let mut package = Package::new();
    let model = format!(
        "<model unit=\"inch\"><metadata name=\"Application\">Other</metadata><resources>{}</resources><build><item objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 1 1 0\"/></build></model>",
        mesh_text(1, 1.0, &["8"])
    );
    package.set("3D/3dmodel.model", model.into_bytes());
    let mut loaded = load(package).unwrap();
    assert_eq!(loaded.warnings, [Warning::NoProjectSettings]);
    let plate = &mut loaded.document.plates[0];
    assert_eq!((plate.settings.palette.len(), plate.placements[0].transform.0[9]), (2, 25.4));
    let mut second = plate.clone();
    second.id = PlateId("second".into());
    second.label = "Second".into();
    second.placements[0].id = PlacementId("second".into());
    second.settings.palette[1].color = parse_color("#112233").unwrap();
    second.settings.purge.volumes = vec![];
    loaded.document.plates.push(second);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let written = text(&package, "3D/3dmodel.model");
    assert!(written.contains("BambuStudio-") && written.contains("custom=\"3\"") && written.contains("unit=\"inch\""));
    let again = load(package).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
    let meshes: Vec<_> = again.document.objects.values().map(|object| object.parts[0].mesh.clone()).collect();
    assert!(meshes.iter().all(|mesh| **mesh == *loaded.document.objects.values().next().unwrap().parts[0].mesh));
}

#[test]
fn objects_without_a_placement_are_kept_outside_the_plates() {
    let mut loaded = Sample::default().load();
    let second = loaded.document.plates[0].placements.remove(1);
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let written = saved.compatibility.unwrap();
    let spare = written.objects.iter().find(|object| object.object == second.object).unwrap();
    assert!(spare.placements.is_empty() && spare.plate.is_none());
    let again = load(package.clone()).unwrap();
    assert_eq!(look(&again.document), look(&loaded.document));
    assert_eq!((again.document.objects.len(), again.document.unplaced.len()), (2, 0));
    assert!(text(&package, "3D/3dmodel.model").contains("printable=\"0\""));
}

#[test]
fn pieces_outside_every_plate_stay_outside() {
    let sample = Sample { items: vec![(2, 50.0, 50.0), (2, 350.0, 60.0), (4, 100.0, 100.0)], plates: vec![("One", vec![(2, 0), (4, 0)])], ..Sample::default() };
    let mut loaded = sample.load();
    assert_eq!(loaded.document.unplaced.len(), 1);
    let mut second = loaded.document.plates[0].clone();
    second.id = PlateId("new".into());
    second.placements.clear();
    loaded.document.plates.extend([second.clone(), Plate { id: PlateId("third".into()), ..second }]);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package).unwrap().document;
    assert_eq!((again.plates.len(), again.unplaced.len()), (3, 1));
}

#[test]
fn listed_pieces_and_positions_are_reconciled() {
    let sample = Sample { plates: vec![("One", vec![(2, 1)]), ("Two", vec![])], ..Sample::default() };
    let loaded = sample.load();
    let count = |plate: usize| loaded.document.plates[plate].placements.len();
    assert_eq!((count(0), count(1)), (2, 1));
    assert!(loaded.warnings.iter().any(|warning| matches!(warning, Warning::StandsOnOtherPlate { listed: 1, standing: 2, .. })));
    let area = ("printable_area", "[]".to_string());
    let loaded = Sample { project: vec![area], plates: vec![("One", vec![(2, 0), (2, 1), (4, 0)])], ..Sample::default() }.load();
    assert_eq!(loaded.document.plates[0].placements.len(), 3);
}

#[test]
fn old_volumes_become_parts() {
    let mut package = Package::new();
    let model = "<model xmlns:slic3rpe=\"s\"><metadata name=\"Application\">AnycubicSlicer-1.4.4</metadata><resources><object id=\"1\"><mesh><vertices><vertex x=\"0\" y=\"0\" z=\"0\"/><vertex x=\"9\" y=\"0\" z=\"0\"/><vertex x=\"0\" y=\"9\" z=\"0\"/><vertex x=\"0\" y=\"0\" z=\"9\"/></vertices><triangles><triangle v1=\"0\" v2=\"1\" v3=\"2\" slic3rpe:mmu_segmentation=\"8\"/><triangle v1=\"1\" v2=\"2\" v3=\"3\"/><triangle v1=\"0\" v2=\"1\" v3=\"3\"/></triangles></mesh></object></resources><build><item objectid=\"1\" transform=\"1 0 0 0 1 0 0 0 1 50 50 0\"/></build></model>";
    package.set("3D/3dmodel.model", model.into());
    package.set("Metadata/Slic3r_PE_model.config", b"<config><object id=\"1\"><metadata type=\"object\" key=\"name\" value=\"Old\"/><volume firstid=\"0\" lastid=\"0\"><metadata type=\"volume\" key=\"name\" value=\"top\"/></volume><volume firstid=\"1\" lastid=\"2\"><metadata type=\"volume\" key=\"volume_type\" value=\"ParameterModifier\"/></volume></object></config>".to_vec());
    package.set("Metadata/Slic3r_PE.config", b"; bed_shape = 0x0,220x0,220x220,0x220\n; extruder_colour = #FF0000;#00FF00\n".to_vec());
    let mut loaded = load(package).unwrap();
    let object = loaded.document.objects.values().next().unwrap();
    assert_eq!(object.name, "Old");
    assert_eq!(object.parts.iter().map(|part| part.mesh.triangles.len()).collect::<Vec<_>>(), [1, 2]);
    assert_eq!(object.parts[1].kind, PartKind::Modifier);
    assert_eq!(loaded.document.plates[0].settings.palette[1].color, parse_color("#00FF00").unwrap());
    loaded.document.plates[0].label = "New".into();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(look(&load(package).unwrap().document), look(&loaded.document));
}

#[test]
fn random_edits_never_disturb_other_plates() {
    let mut random = Random(0x5EED);
    for round in 0..150 {
        let choices = ["", "4", "8", "0C", "1C", "481", "8C43", "0C1C481C7"];
        let mut paint = vec![""; 4];
        paint.iter_mut().for_each(|text| *text = choices[random.below(choices.len())]);
        paint.retain(|text| text.is_empty() || paint::decode(text).is_ok());
        let mut loaded = Sample { paint, ..Sample::default() }.load();
        for _ in 0..=random.below(3) {
            let before = look(&loaded.document);
            let plate = random.below(2);
            let colors = loaded.document.plates[plate].settings.palette.len();
            match random.below(5) {
                0 => recolor(&mut loaded.document, plate, random.below(colors), ["#010203", "#FFFFFF", "#D4A840"][random.below(3)]),
                1 => {
                    let slot = SlotIndex(random.below(colors) as u8);
                    let placement = &mut loaded.document.plates[plate].placements[0];
                    if let Some(own) = placement.color_map.values_mut().next() {
                        *own = slot;
                    }
                }
                2 => {
                    let value = SettingValue::One(random.below(9).to_string());
                    loaded.document.plates[plate].settings.process.changes.insert("wall_loops".into(), value);
                }
                3 => loaded.document.plates[plate].placements[0].transform.0[9] += 0.1 * random.below(100) as f64,
                _ => loaded.document.plates[plate].label = format!("Plate {round}"),
            }
            assert_eq!(look(&loaded.document)[1 - plate], before[1 - plate]);
            let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
            let again = load(package).unwrap();
            assert_eq!(look(&again.document), look(&loaded.document), "round {round}");
        }
    }
}

#[test]
fn damaged_files_never_panic() {
    let mut random = Random(0xBAD);
    let sample = Sample {
        extra: vec![
            ("Metadata/layer_config_ranges.xml", "<objects><object id=\"1\"><range><option opt_key=\"extruder\">3</option></range></object></objects>".into()),
            ("Metadata/custom_gcode_per_layer.xml", "<c><plate><plate_info id=\"2\"/><layer type=\"2\" extruder=\"2\"/></plate></c>".into()),
        ],
        ..Sample::default()
    };
    let package = sample.package();
    let entries: Vec<String> = package.entries().map(str::to_string).collect();
    let words: [&[u8]; 14] = [
        b"<", b">", b"\"", b"&#xFFFFFFFF;", b"99999999999999999999", b"-1", b"nan", b"1e999", b"0", b"</object>", b"<object>", b"\xFF\xFE",
        b"/3D/3dmodel.model", b"[",
    ];
    let mut readable = 0;
    for _ in 0..3000 {
        let mut damaged = package.clone();
        for _ in 0..=random.below(3) {
            let entry = &entries[random.below(entries.len())];
            let Ok(mut bytes) = damaged.bytes(entry) else { continue };
            let start = random.below(bytes.len());
            let end = (start + random.below(24)).min(bytes.len());
            match random.below(4) {
                0 => bytes.truncate(start),
                1 => drop(bytes.splice(start..end, words[random.below(words.len())].iter().copied())),
                2 => drop(bytes.drain(start..end)),
                _ => {
                    let copy = bytes[start..end].to_vec();
                    let at = random.below(bytes.len());
                    bytes.splice(at..at, copy);
                }
            }
            damaged.set(entry, bytes);
        }
        let Ok(mut loaded) = load(damaged) else { continue };
        readable += 1;
        loaded.document.plates[0].label.push('!');
        let _ = write(&loaded.document, Some(&loaded.source));
    }
    assert!(readable > 1000, "{readable}");
}

#[test]
fn cycles_and_explosions_of_components_are_bounded() {
    let mut package = Package::new();
    let mut objects = String::new();
    for level in 1..=9 {
        let components = format!("<component objectid=\"{}\"/>", level + 1).repeat(100);
        objects.push_str(&format!("<object id=\"{level}\"><components>{components}</components></object>"));
    }
    objects.push_str(&mesh_text(10, 1.0, &[]));
    objects.push_str("<object id=\"20\"><components><component objectid=\"20\"/><component objectid=\"10\"/></components></object>");
    let model = format!("<model><resources>{objects}</resources><build><item objectid=\"1\"/><item objectid=\"20\"/></build></model>");
    package.set("3D/3dmodel.model", model.into_bytes());
    let loaded = load(package).unwrap();
    assert!(loaded.warnings.iter().filter(|warning| matches!(warning, Warning::TooManyComponents { .. })).count() >= 2);
}

#[test]
fn unusable_packages_are_errors() {
    assert!(matches!(load(Package::new()), Err(LoadError::NoModel)));
    let mut package = Package::new();
    package.set("3D/3dmodel.model", b"<model><resources/>".to_vec());
    assert!(matches!(load(package.clone()), Err(LoadError::BrokenModel { .. })));
    package.set("3D/3dmodel.model", b"<model><resources/><build><item objectid=\"7\"/></build></model>".to_vec());
    assert!(matches!(load(package), Err(LoadError::NoObjects)));
    assert!(Package::from_bytes(vec![0; 100], &Limits::default()).is_err());
}

fn with_repeated_model(copies: &[(u32, f64)]) -> Vec<u8> {
    let mut data = Vec::new();
    let mut directory = Vec::new();
    let mut add = |name: &str, text: &str| {
        let mut one = Package::new();
        one.set(name, text.as_bytes().to_vec());
        let folder = Folder::new();
        one.write(&folder.file("one")).unwrap();
        let raw = std::fs::read(folder.file("one")).unwrap();
        let end = raw.len() - 22;
        let central = u32::from_le_bytes(raw[end + 16..end + 20].try_into().unwrap()) as usize;
        let mut entry = raw[central..end].to_vec();
        entry[42..46].copy_from_slice(&(data.len() as u32).to_le_bytes());
        directory.push(entry);
        data.extend_from_slice(&raw[..central]);
    };
    let part = |id: u32, size: f64| format!("{HEAD}<resources>{}</resources><build/></model>", mesh_text(id, size, &[]));
    let ids: std::collections::BTreeSet<u32> = copies.iter().map(|(id, _)| *id).collect();
    let components: String = ids.iter().map(|id| format!("<component p:path=\"/3D/a.model\" objectid=\"{id}\"/>")).collect();
    add("3D/3dmodel.model", &format!("{HEAD}<resources><object id=\"90\"><components>{components}</components></object></resources><build><item objectid=\"90\"/></build></model>"));
    for (id, size) in copies {
        add("3D/a.model", &part(*id, *size));
    }
    let start = data.len() as u32;
    let count = (directory.len() as u16).to_le_bytes();
    let directory = directory.concat();
    data.extend_from_slice(&directory);
    data.extend_from_slice(b"PK\x05\x06\0\0\0\0");
    data.extend_from_slice(&count);
    data.extend_from_slice(&count);
    data.extend_from_slice(&(directory.len() as u32).to_le_bytes());
    data.extend_from_slice(&start.to_le_bytes());
    data.extend_from_slice(&[0, 0]);
    data
}

#[test]
fn a_repeated_model_uses_the_copy_other_apps_read() {
    let package = Package::from_bytes(with_repeated_model(&[(1, 1.0), (1, 2.0), (1, 3.0)]), &Limits::default()).unwrap();
    let read = package.bytes("3D/a.model").unwrap();
    let mut loaded = load(package).unwrap();
    assert!(loaded.warnings.contains(&Warning::RepeatedEntry { entry: "3D/a.model".into(), is_recovered: false }));
    let size = loaded.document.objects.values().next().unwrap().parts[0].mesh.vertices[1][0];
    assert!(String::from_utf8(read.clone()).unwrap().contains(&format!("<vertex x=\"{size}\" y=\"0\"")));
    loaded.document.plates[0].label = "New".into();
    let (saved, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(saved.bytes("3D/a.model").unwrap(), read);
    assert_eq!(saved.entries().filter(|entry| entry.contains("a_copy_")).count(), 2);
    assert!(saved.repeated().is_empty());
    let same = load(Package::from_bytes(with_repeated_model(&[(1, 1.0), (1, 1.0)]), &Limits::default()).unwrap()).unwrap();
    assert!(!same.warnings.iter().any(|warning| matches!(warning, Warning::RepeatedEntry { .. })));
}

#[test]
fn pieces_from_every_repeated_copy_are_read_and_saved_apart() {
    let mut loaded = load(Package::from_bytes(with_repeated_model(&[(1, 1.0), (5, 2.0), (7, 3.0)]), &Limits::default()).unwrap()).unwrap();
    let sizes = |loaded: &Loaded| -> Vec<f32> {
        let parts = &loaded.document.objects.values().next().unwrap().parts;
        parts.iter().map(|part| part.mesh.vertices[1][0]).collect()
    };
    assert_eq!(sizes(&loaded), [1.0, 2.0, 3.0]);
    assert!(loaded.warnings.contains(&Warning::RepeatedEntry { entry: "3D/a.model".into(), is_recovered: true }));
    loaded.document.plates[0].label = "New".into();
    let (saved, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(saved.repeated().is_empty());
    let again = load(saved).unwrap();
    assert_eq!(sizes(&again), [1.0, 2.0, 3.0]);
    assert!(!again.warnings.iter().any(|warning| matches!(warning, Warning::RepeatedEntry { .. })));
}

#[test]
fn private_settings_removed_by_the_project_are_not_an_edit() {
    let sample = Sample {
        project: vec![("print_host", "\"10.0.0.1\"".into()), ("host_type", "\"octoprint\"".into())],
        extra: vec![("Metadata/plate_1.gcode", "G1".into())],
        ..Sample::default()
    };
    let mut loaded = sample.load();
    let printer = loaded.document.plates[0].settings.printer.profile.clone();
    let mut profile = loaded.document.profiles.remove(&printer).unwrap();
    assert!(profile.values.remove("print_host").is_some() && profile.values.remove("host_type").is_some());
    let adopted = ProfileId("sha256:adopted".into());
    loaded.document.profiles.insert(adopted.clone(), profile);
    for plate in &mut loaded.document.plates {
        plate.settings.printer.profile = adopted.clone();
    }
    assert!(loaded.source.is_unchanged(&loaded.document));
    settle_all(&mut loaded.document);
    assert!(!loaded.document.units.is_empty() && loaded.source.is_unchanged(&loaded.document));
    let mut counted = loaded.document.clone();
    counted.units.values_mut().for_each(|unit| unit.count += 1);
    assert!(!loaded.source.is_unchanged(&counted));
    loaded.document.plates[1].label = "New".into();
    assert!(!loaded.source.is_unchanged(&loaded.document));
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(package.contains("Metadata/plate_1.gcode"));
    assert!(text(&package, "Metadata/project_settings.config").contains("print_host"));
}

#[test]
fn new_meshes_avoid_identifiers_nobody_uses() {
    let sample = Sample::default();
    let mut package = sample.package();
    let entry = "3D/Objects/a.model";
    let unused: String = (5..12).map(|identifier| mesh_text(identifier, 1.0, &[])).collect();
    let model = text(&package, entry).replace("</resources>", &format!("{unused}</resources>"));
    package.set(entry, model.into_bytes());
    let config = text(&package, "Metadata/model_settings.config");
    let config = config.replace("</object>\n", "<part id=\"40\" subtype=\"normal_part\"><metadata key=\"name\" value=\"lost\"/></part></object>\n");
    package.set("Metadata/model_settings.config", config.into_bytes());
    let mut loaded = load(package).unwrap();
    recolor(&mut loaded.document, 1, 1, "#0000FF");
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(text(&package, "3D/Objects/object_41.model").contains("<object id=\"41\""));
    assert!(text(&package, "Metadata/model_settings.config").contains("value=\"lost\""));
    assert_eq!(look(&load(package).unwrap().document), look(&loaded.document));
}

#[test]
fn many_pieces_take_linear_time() {
    let count = 20_000;
    let items = (0..count).map(|index| (2, f64::from(index % 200) + 0.25, f64::from(index / 200) + 0.5)).collect();
    let sample = Sample { items, plates: vec![("One", vec![]), ("Two", vec![])], ..Sample::default() };
    let started = std::time::Instant::now();
    let mut loaded = sample.load();
    let mut copy = loaded.document.plates[0].clone();
    copy.id = PlateId("copy".into());
    copy.settings.palette[0].color = parse_color("#010203").unwrap();
    copy.placements.iter_mut().for_each(|placement| placement.id.0.push_str("-copy"));
    loaded.document.plates.push(copy);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package).unwrap();
    assert_eq!(again.document.plates[2].placements.len(), count as usize);
    assert!(started.elapsed().as_secs() < 20, "{:?}", started.elapsed());
}

#[test]
fn short_filament_lists_are_padded_but_stay_short_in_the_file() {
    let sample = Sample { project: vec![("pressure_advance", texts(["0.02", "0.03"]))], ..Sample::default() };
    let mut loaded = sample.load();
    let advance = |document: &Document, slot: usize| {
        let filament = &document.plates[0].settings.palette[slot].filament;
        first(&document.profiles[&filament.profile].values["pressure_advance"]).to_string()
    };
    assert_eq!([0, 1, 2, 3].map(|slot| advance(&loaded.document, slot)), ["0.02", "0.03", "0.02", "0.02"]);
    let written = |document: &Document, source: &Source| {
        let (package, _) = write(document, Some(source)).unwrap();
        ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap().list("pressure_advance")
    };
    loaded.document.plates[0].label = "New".into();
    assert_eq!(written(&loaded.document, &loaded.source).len(), 2);
    recolor(&mut loaded.document, 1, 1, "#0000FF");
    assert_eq!(written(&loaded.document, &loaded.source), ["0.02", "0.03", "0.02", "0.02", "0.03"]);
}

#[test]
fn unplaced_pieces_keep_their_colors_through_the_shelf() {
    let sample = Sample { items: vec![(2, 50.0, 50.0), (2, 900.0, 60.0), (4, 100.0, 100.0)], plates: vec![("One", vec![(2, 0), (4, 0)])], ..Sample::default() };
    let mut loaded = sample.load();
    let outside = |document: &Document| -> Vec<Vec<(u8, Color)>> {
        let color = |slot: &SlotIndex| document.shelf[usize::from(slot.0)].color;
        document.unplaced.iter().map(|placement| placement.color_map.iter().map(|(id, slot)| (id.0, color(slot))).collect()).collect()
    };
    let before = outside(&loaded.document);
    assert_eq!((before[0].len(), loaded.document.shelf.len()), (3, 3));
    for slot in 0..3 {
        recolor(&mut loaded.document, 0, slot, ["#010101", "#020202", "#030303"][slot]);
    }
    assert_eq!(outside(&loaded.document), before);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let again = load(package).unwrap().document;
    let colors = |found: Vec<Vec<(u8, Color)>>| found.into_iter().flatten().map(|(_, color)| color).collect::<std::collections::HashSet<_>>().len();
    assert_eq!(colors(outside(&again)), 3);
    assert_eq!(again.shelf.iter().map(|slot| slot.color).collect::<Vec<_>>(), loaded.document.shelf.iter().map(|slot| slot.color).collect::<Vec<_>>());
    assert_eq!(look(&again), look(&loaded.document));

    let same = sample.load();
    let mut labelled = same.document.clone();
    labelled.plates[0].label = "New".into();
    let (package, _) = write(&labelled, Some(&same.source)).unwrap();
    assert_eq!(package.bytes("Metadata/project_settings.config").unwrap(), sample.package().bytes("Metadata/project_settings.config").unwrap());
    assert_eq!(load(package).unwrap().document.shelf, same.document.shelf);
}

#[test]
fn another_prefix_for_the_production_namespace_is_kept() {
    let mut package = Sample::default().package();
    let model = text(&package, "3D/3dmodel.model");
    let model = model.replace("p:path", "p:UUID=\"00020000-b206-40ff-9872-83e8017abed1\" p:path");
    let model = model.replace("xmlns:p=", "xmlns:prod=").replace("p:UUID", "prod:UUID").replace("p:path", "prod:path").replace("extensions=\"p\"", "extensions=\"prod\"");
    package.set("3D/3dmodel.model", model.into_bytes());
    let mut loaded = load(package).unwrap();
    recolor(&mut loaded.document, 1, 1, "#0000FF");
    let mut mesh = loaded.document.objects.values().next().unwrap().clone();
    mesh.id = ObjectId("new".into());
    mesh.source = None;
    mesh.parts.iter_mut().for_each(|part| {
        part.source = None;
        part.mesh = Arc::new(Mesh { vertices: vec![[0.0; 3], [5.0, 0.0, 0.0], [0.0, 5.0, 5.0]], triangles: vec![[0, 1, 2]] });
        part.paint = Arc::default();
    });
    let mut placement = loaded.document.plates[0].placements.iter().find(|placement| loaded.document.objects[&placement.object].color == mesh.color).unwrap().clone();
    placement.id = PlacementId("new".into());
    placement.object = mesh.id.clone();
    placement.color_map.retain(|color, _| *color == mesh.color);
    loaded.document.plates[0].placements.push(placement);
    loaded.document.objects.insert(mesh.id.clone(), mesh);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let written = text(&package, "3D/3dmodel.model");
    assert!(!written.contains(" p:"));
    let copied = written.split("prod:UUID=\"").skip(1).map(|rest| rest.split('"').next().unwrap()).filter(|id| id.starts_with("0002") && id.contains("-b206-"));
    assert!(written.matches("<component ").count() > 3);
    assert_eq!(copied.count(), 3);
    assert_eq!(look(&load(package).unwrap().document), look(&loaded.document));
}

#[test]
fn a_failed_save_leaves_the_existing_file_alone() {
    let folder = Folder::new();
    let path = folder.file("project.3mf");
    std::fs::write(&path, b"previous").unwrap();
    let mut loaded = Sample::default().load();
    let missing = ProfileId("missing".into());
    loaded.document.plates[0].settings.process.profile = missing;
    assert!(matches!(save(&loaded.document, Some(&loaded.source), &|_| vec![], &path), Err(SaveError::MissingProfile(_))));
    assert_eq!(std::fs::read(&path).unwrap(), b"previous");
    assert_eq!(std::fs::read_dir(&folder.0).unwrap().count(), 1);
}

#[test]
fn private_changes_removed_by_the_project_stay_in_the_file() {
    let sample = Sample {
        project: vec![
            ("bed_custom_model", "\"/home/someone/bed.stl\"".into()),
            ("notes", "\"ask someone@example.com\"".into()),
            ("post_process", "[\"/usr/bin/script\"]".into()),
            ("different_settings_to_system", "[\"notes;post_process\",\"\",\"\",\"bed_custom_model\"]".into()),
        ],
        extra: vec![("Metadata/plate_1.gcode", "G1".into())],
        ..Sample::default()
    };
    let mut loaded = sample.load();
    let mut removed = 0;
    for plate in &mut loaded.document.plates {
        for using in [&mut plate.settings.printer, &mut plate.settings.process] {
            let count = using.changes.len();
            using.changes.retain(|key, value| !slicer_model::private::is_private_setting(key, value));
            removed += count - using.changes.len();
        }
    }
    let profiles = std::mem::take(&mut loaded.document.profiles);
    for (id, mut profile) in profiles {
        profile.values = slicer_model::private::public_settings(&profile.values);
        loaded.document.profiles.insert(id, profile);
    }
    assert!(removed > 0);
    assert!(loaded.source.is_unchanged(&loaded.document));
    loaded.document.plates[1].label = "New".into();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(package.contains("Metadata/plate_1.gcode"));
    let project = text(&package, "Metadata/project_settings.config");
    for kept in ["/home/someone/bed.stl", "someone@example.com", "/usr/bin/script", "notes;post_process"] {
        assert!(project.contains(kept), "{kept}");
    }
    loaded.document.plates[0].settings.process.changes.insert("wall_loops".into(), SettingValue::One("7".into()));
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let project = text(&package, "Metadata/project_settings.config");
    for kept in ["/home/someone/bed.stl", "someone@example.com", "/usr/bin/script", "post_process"] {
        assert!(project.contains(kept), "{kept}");
    }
}

#[test]
fn settings_that_name_a_filament_follow_each_plate() {
    let sample = Sample { paint: vec![], project: vec![("support_filament", "\"3\"".into()), ("enable_support", "\"1\"".into())], ..Sample::default() };
    let mut loaded = sample.load();
    let position = |document: &Document, plate: usize| -> usize { first(&document.plates[plate].settings.process.changes["support_filament"]).parse().unwrap() };
    let color = |document: &Document, plate: usize| document.plates[plate].settings.palette[position(document, plate) - 1].color;
    assert_eq!((position(&loaded.document, 0), position(&loaded.document, 1)), (2, 2));
    assert_eq!((color(&loaded.document, 0), color(&loaded.document, 1)), (parse_color("#D4A840").unwrap(), parse_color("#D4A840").unwrap()));
    let project = |package: &Package| ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    loaded.document.plates[0].label.push('!');
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(project(&package).text("support_filament").as_deref(), Some("3"));
    assert!(saved.compatibility.unwrap().objects.iter().all(|object| !object.settings.contains_key("support_filament")));

    recolor(&mut loaded.document, 1, 1, "#0000FF");
    for source in [Some(&loaded.source), None] {
        let mut document = loaded.document.clone();
        if source.is_none() {
            document.objects.values_mut().flat_map(|object| &mut object.parts).for_each(|part| part.source = None);
        }
        let (package, saved) = write(&document, source).unwrap();
        let project = project(&package);
        assert_eq!(project.text("support_filament").unwrap_or("0".into()), "0");
        for object in saved.compatibility.unwrap().objects {
            let number: usize = first(&object.settings["support_filament"]).parse().unwrap();
            let expected = if object.plate.as_ref() == Some(&document.plates[1].id) { "#0000FF" } else { "#D4A840" };
            assert_eq!(project.list("filament_colour")[number - 1], expected);
        }
    }
    let object = loaded.document.objects.values_mut().find(|object| object.name == "Second").unwrap();
    object.overrides.insert("support_filament".into(), SettingValue::One("4".into()));
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let second = saved.compatibility.unwrap().objects.into_iter().find(|written| loaded.document.objects[&written.object].name == "Second").unwrap();
    let number: usize = first(&second.settings["support_filament"]).parse().unwrap();
    assert_eq!(project(&package).list("filament_colour")[number - 1], "#B02A2A");
}

#[test]
fn colors_of_ranges_and_layers_are_reserved() {
    let changes = |first: &str, second: &str| format!("<c><plate><plate_info id=\"2\"/><layer top_z=\"1\" type=\"2\" extruder=\"{first}\"/><layer top_z=\"2\" type=\"2\" extruder=\"{second}\"/></plate></c>");
    let sample = Sample {
        paint: vec![],
        extra: vec![
            ("Metadata/layer_config_ranges.xml", "<objects><object id=\"1\"><range><option opt_key=\"extruder\">3</option></range></object></objects>".into()),
            ("Metadata/custom_gcode_per_layer.xml", changes("2", "4")),
        ],
        ..Sample::default()
    };
    let mut loaded = sample.load();
    let plate = &loaded.document.plates[1];
    assert_eq!(plate.settings.palette.len(), 4);
    assert_eq!(plate.reserved_slots, [SlotIndex(1), SlotIndex(3)].into());
    assert_eq!(plate.placements[0].color_map.keys().copied().collect::<Vec<_>>(), [ColorId(1), ColorId(3)]);
    assert_eq!(loaded.document.objects[&plate.placements[0].object].reserved_colors, [ColorId(3)].into());
    recolor(&mut loaded.document, 1, 3, "#0000FF");
    recolor(&mut loaded.document, 1, 2, "#00FF00");
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let colors = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap().list("filament_colour");
    let numbers = |entry: &str, mark: &str, end: char| -> Vec<String> {
        let text = text(&package, entry);
        text.split(mark).skip(1).map(|rest| colors[rest.split(end).next().unwrap().parse::<usize>().unwrap() - 1].clone()).collect()
    };
    assert_eq!(numbers("Metadata/custom_gcode_per_layer.xml", "extruder=\"", '"'), ["#000000", "#0000FF"]);
    let mut ranges = numbers("Metadata/layer_config_ranges.xml", "\"extruder\">", '<');
    ranges.sort();
    assert_eq!(ranges, ["#00FF00", "#D4A840"]);
    let again = load(package).unwrap().document;
    assert_eq!(look(&again), look(&loaded.document));
    assert_eq!(again.plates[1].reserved_slots.len(), 2);
}

#[test]
fn settings_that_point_outside_stay_in_the_standard_entries() {
    let private = [("post_process", "[\"/home/someone/run.py\"]"), ("bed_custom_model", "\"C:/bed.stl\""), ("print_host", "\"10.0.0.9\""), ("printhost_apikey", "\"k\"")];
    let mut project: Vec<_> = private.iter().map(|(key, value)| (*key, value.to_string())).collect();
    project.push(("different_settings_to_system", texts(["post_process;wall_loops", "", "", "", "", "bed_custom_model;print_host"])));
    let mut loaded = Sample { project, ..Sample::default() }.load();
    let before = loaded.source.package().bytes("Metadata/project_settings.config").unwrap();
    let before = ProjectFile::parse(&before).unwrap();
    let mut profiles = BTreeMap::new();
    for (id, mut profile) in std::mem::take(&mut loaded.document.profiles) {
        profile.values.retain(|key, value| !is_private_setting(key, value));
        profiles.insert(id, profile);
    }
    loaded.document.profiles = profiles;
    for plate in &mut loaded.document.plates {
        plate.settings.process.changes.retain(|key, value| !is_private_setting(key, value));
        plate.settings.printer.changes.retain(|key, value| !is_private_setting(key, value));
    }
    assert!(loaded.source.is_unchanged(&loaded.document));
    recolor(&mut loaded.document, 0, 0, "#0000FF");
    let mut printer = loaded.document.profiles[&loaded.document.plates[0].settings.printer.profile].clone();
    printer.name = "Another".into();
    loaded.document.profiles.insert(ProfileId("another".into()), printer);
    for retarget in [false, true] {
        if retarget {
            loaded.document.plates[0].settings.printer.profile = ProfileId("another".into());
        }
        let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
        let after = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
        for (key, _) in private {
            assert_eq!(after.values.get(key), before.values.get(key), "{key}");
        }
        let changed = after.list("different_settings_to_system");
        assert_eq!((changed[0].as_str(), changed.last().unwrap().as_str()), ("post_process;wall_loops", "bed_custom_model;print_host"));
    }
}

#[test]
fn odd_lists_survive_a_rename() {
    let parents = ["process", "a", "b", "c", "d", "x", "y", ""];
    let table: Vec<u32> = (0..16).collect();
    let sample = Sample { project: vec![("inherits_group", texts(parents)), ("transmittance_matrix", texts(&table))], ..Sample::default() };
    let mut loaded = sample.load();
    let two = &loaded.document.plates[1].settings;
    assert_eq!(two.process.changes["transmittance_matrix"], SettingValue::Many([0, 1, 2, 4, 5, 6, 8, 9, 10].map(|cell| cell.to_string()).to_vec()));
    loaded.document.plates[0].label.push('!');
    let project = |package: &Package| ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(project(&package).list("inherits_group"), parents);
    assert_eq!(project(&package).list("transmittance_matrix").len(), 16);
    recolor(&mut loaded.document, 1, 1, "#0000FF");
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(project(&package).list("inherits_group"), ["process", "a", "b", "c", "d", "b", ""]);
    let table = project(&package).list("transmittance_matrix");
    assert_eq!((table.len(), table[1].as_str(), table[4].as_str()), (25, "1", "1"));
}

#[test]
fn the_kobra_x_gets_its_own_purge_multiplier() {
    let project = |package: &Package| ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap();
    let mut loaded = Sample::default().load();
    let (other, _) = {
        let mut document = loaded.document.clone();
        document.plates[0].label = "New".into();
        write(&document, Some(&loaded.source)).unwrap()
    };
    assert_eq!(project(&other).text("printer_flush_multiplier"), None);
    let mut printer = loaded.document.profiles[&loaded.document.plates[0].settings.printer.profile].clone();
    printer.name = "Anycubic Kobra X 0.4 nozzle".into();
    printer.values.insert("printer_model".into(), SettingValue::One("Anycubic Kobra X".into()));
    let id = ProfileId("kobra".into());
    loaded.document.profiles.insert(id.clone(), printer);
    for plate in &mut loaded.document.plates {
        plate.settings.printer = ProfileUse { profile: id.clone(), changes: Settings::new() };
    }
    loaded.document.plates[1].settings.purge.multiplier = "1.2".into();
    let (package, saved) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(project(&package).text("printer_flush_multiplier").as_deref(), Some("1.2"));
    assert_eq!(project(&package).list("flush_multiplier"), ["1.2"]);
    assert_eq!(project(&package).list("different_settings_to_system").last().unwrap(), "printer_flush_multiplier");
    assert!(saved.warnings.contains(&Warning::PurgeDiffersBetweenPlates));

    loaded.document.plates[1].settings.purge.multiplier = "1".into();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert_eq!(project(&package).text("printer_flush_multiplier").as_deref(), Some("1"));
    assert_eq!(project(&package).list("different_settings_to_system").last().unwrap(), "printer_flush_multiplier");
    let mut again = load(package).unwrap();
    assert_eq!(again.document.plates[1].settings.purge.multiplier, "1");
    again.document.plates[0].label = "Later".into();
    let (package, _) = write(&again.document, Some(&again.source)).unwrap();
    assert_eq!(project(&package).list("different_settings_to_system").last().unwrap(), "printer_flush_multiplier");
}

#[test]
fn a_copied_plate_keeps_its_pauses_and_follows_its_own_colors() {
    let changes = "<c><plate><plate_info id=\"2\"/><layer top_z=\"1\" type=\"2\" extruder=\"4\" color=\"\"/><layer top_z=\"2\" type=\"1\" extruder=\"1\" gcode=\"M600\"/></plate></c>";
    let extra = vec![("Metadata/custom_gcode_per_layer.xml", changes.into())];
    let mut loaded = Sample { paint: vec![], extra, ..Sample::default() }.load();
    let mut copy = loaded.document.plates[1].clone();
    copy.copied_from = vec![PlateId("copy of the copy".into()), std::mem::replace(&mut copy.id, PlateId("copy".into()))];
    copy.placements.iter_mut().for_each(|placement| placement.id = PlacementId(format!("{} copy", placement.id.0)));
    loaded.document.plates.insert(0, copy);
    let changed = usize::from(loaded.document.plates[0].reserved_slots.iter().next_back().unwrap().0);
    recolor(&mut loaded.document, 0, changed, "#0000FF");
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let colors = ProjectFile::parse(&package.bytes("Metadata/project_settings.config").unwrap()).unwrap().list("filament_colour");
    let text = text(&package, "Metadata/custom_gcode_per_layer.xml");
    let color = |plate: u32| {
        let own = text.split(&format!("<plate_info id=\"{plate}\"/>")).nth(1).unwrap().split("</plate>").next().unwrap();
        assert!(own.contains("M600") && own.matches("<layer").count() == 2);
        let number: usize = own.split("extruder=\"").nth(1).unwrap().split('"').next().unwrap().parse().unwrap();
        colors[number - 1].clone()
    };
    assert_eq!((color(1).as_str(), text.matches("<plate_info").count()), ("#0000FF", 2));
    assert_ne!(color(3), "#0000FF");
    let again = load(package).unwrap().document;
    assert_eq!(again.plates[0].reserved_slots.len(), again.plates[2].reserved_slots.len());
}

#[test]
fn every_copy_of_a_repeated_mesh_entry_is_read_and_kept() {
    let mut bytes = Vec::new();
    let mut directory: Vec<Vec<u8>> = Vec::new();
    let mut add = |name: &str, content: &str| {
        let start = (bytes.len() as u32).to_le_bytes();
        let checksum = content.bytes().fold(!0u32, |sum, byte| (0..8).fold(sum ^ u32::from(byte), |sum, _| (sum >> 1) ^ (0xEDB8_8320 & (sum & 1).wrapping_neg())));
        let mut common = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        common.extend((!checksum).to_le_bytes());
        common.extend((content.len() as u32).to_le_bytes());
        common.extend((content.len() as u32).to_le_bytes());
        common.extend((name.len() as u16).to_le_bytes());
        common.extend([0, 0]);
        directory.push([b"PK\x01\x02\x14\0".as_slice(), &common, &[0; 10], &start, name.as_bytes()].concat());
        bytes.extend([b"PK\x03\x04".as_slice(), &common, name.as_bytes(), content.as_bytes()].concat());
    };
    let object = |id: u32, mesh: u32| format!("<object id=\"{id}\"><components><component p:path=\"/3D/a.model\" objectid=\"{mesh}\"/></components></object>");
    let main = format!("{HEAD}<resources>{}{}{}</resources><build><item objectid=\"11\"/><item objectid=\"12\"/><item objectid=\"13\"/></build></model>", object(11, 1), object(12, 2), object(13, 3));
    add("3D/3dmodel.model", &main);
    for mesh in 1..=3u32 {
        add("3D/a.model", &format!("{HEAD}<resources>{}</resources><build/></model>", mesh_text(mesh, f64::from(mesh), &[])));
    }
    let (start, size) = (bytes.len() as u32, directory.concat().len() as u32);
    bytes.extend([directory.concat().as_slice(), b"PK\x05\x06\0\0\0\0\x04\0\x04\0", &size.to_le_bytes(), &start.to_le_bytes(), &[0, 0]].concat());
    let mut loaded = load(Package::from_bytes(bytes, &Limits::default()).unwrap()).unwrap();
    let sizes = |document: &Document| -> Vec<f32> {
        let mut sizes: Vec<f32> = document.objects.values().map(|object| object.parts[0].mesh.vertices[1][0]).collect();
        sizes.sort_by(f32::total_cmp);
        sizes
    };
    assert_eq!(sizes(&loaded.document), [1.0, 2.0, 3.0]);
    loaded.document.plates[0].label = "New".into();
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(package.repeated().is_empty());
    assert_eq!(text(&package, "3D/_rels/3dmodel.model.rels").matches("/3D/a_copy_").count(), 2);
    assert_eq!(sizes(&load(package).unwrap().document), [1.0, 2.0, 3.0]);
}

fn with_new_plate_ids(loaded: &mut Loaded) {
    for (index, plate) in loaded.document.plates.iter_mut().enumerate() {
        plate.id = PlateId(format!("saved before {index}"));
    }
    loaded.source.accept(&loaded.document);
}

#[test]
fn plates_with_their_saved_ids_keep_their_own_pauses() {
    let changes = "<c><plate><plate_info id=\"2\"/><layer top_z=\"2\" type=\"1\" extruder=\"1\" gcode=\"M600\"/></plate></c>";
    let extra = vec![("Metadata/custom_gcode_per_layer.xml", changes.into())];
    let mut loaded = Sample { extra, ..Sample::default() }.load();
    with_new_plate_ids(&mut loaded);
    assert_eq!(loaded.document.plates.iter().map(|plate| loaded.source.pauses(plate)).collect::<Vec<_>>(), [0, 1]);
    for plate in &mut loaded.document.plates {
        plate.label = String::new();
        plate.placements.iter_mut().for_each(|placement| placement.transform.0[9] += 5.0);
    }
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    assert!(text(&package, "Metadata/custom_gcode_per_layer.xml").contains("<plate_info id=\"2\"/><layer"));
    for (plate, pauses) in [(0, 0), (1, 1)] {
        let mut alone = loaded.document.clone();
        alone.plates = vec![alone.plates[plate].clone()];
        let (package, _) = write(&alone, Some(&loaded.source)).unwrap();
        assert_eq!(text(&package, "Metadata/custom_gcode_per_layer.xml").matches("M600").count(), pauses, "plate {plate}");
    }
}

#[test]
fn a_copied_plate_keeps_what_only_the_file_knows() {
    let mut package = Sample::default().package();
    let config = text(&package, "Metadata/model_settings.config");
    let own = "<plate><metadata key=\"first_layer_print_sequence\" value=\"2 1\"/><metadata key=\"vendor_note\" value=\"x\"/><metadata key=\"locked\" value=\"true\"/>";
    package.set("Metadata/model_settings.config", config.replacen("<plate>", own, 1).into_bytes());
    let mut loaded = load(package).unwrap();
    with_new_plate_ids(&mut loaded);
    let mut copy = loaded.document.plates[0].clone();
    copy.copied_from = vec![std::mem::replace(&mut copy.id, PlateId("copy".into()))];
    copy.placements.iter_mut().for_each(|placement| placement.id = PlacementId(format!("{} copy", placement.id.0)));
    loaded.document.plates.push(copy);
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let config = text(&package, "Metadata/model_settings.config");
    let copied = config.rsplit("<plate>").next().unwrap();
    assert!(copied.contains("first_layer_print_sequence") && copied.contains("vendor_note"), "{copied}");
    assert!(copied.contains("key=\"locked\" value=\"false\""), "{copied}");
    let pieces = |plate: usize| loaded.document.plates[plate].placements.len();
    assert_eq!(copied.matches("<model_instance>").count(), pieces(2));
    assert_eq!(load(package).unwrap().document.plates[2].placements.len(), pieces(2));
}

#[test]
fn a_unit_that_starts_or_stops_filling_the_plate_is_an_edit() {
    let mut loaded = Sample::default().load();
    let placed = slicer_model::pieces_on_plates(&loaded.document).into_iter().map(|(object, count)| (object.clone(), count)).collect::<Vec<_>>();
    for (object, count) in placed {
        let id = slicer_model::UnitId(object.0.clone());
        loaded.document.units.insert(id.clone(), slicer_model::Unit::single(id, object, count));
    }
    let plain = loaded.document.clone();
    assert!(loaded.source.is_unchanged(&plain));
    loaded.document.units.values_mut().next().unwrap().full = Some(slicer_model::Full::TIGHT);
    assert!(!loaded.source.is_unchanged(&loaded.document));
    loaded.source.accept(&loaded.document);
    assert!(!loaded.source.is_unchanged(&plain));
}

#[test]
fn a_piece_parked_beside_the_bed_stays_on_its_plate() {
    let mut loaded = Sample::default().load();
    let before: Vec<usize> = loaded.document.plates.iter().map(|plate| plate.placements.len()).collect();
    loaded.document.plates[0].placements[0].transform.0[9] = 330.0;
    let (package, _) = write(&loaded.document, Some(&loaded.source)).unwrap();
    let after: Vec<usize> = load(package).unwrap().document.plates.iter().map(|plate| plate.placements.len()).collect();
    assert_eq!(after, before);
}

#[test]
fn small_files_that_need_much_memory_are_refused_early() {
    let start = std::time::Instant::now();
    let sample = Sample::default().package();
    let model = text(&sample, "3D/3dmodel.model");
    let part = "<component p:path=\"/3D/Objects/a.model\" objectid=\"1\"/>";
    let many_items = model.replacen("</build>", &format!("{}</build>", "<item objectid=\"2\"/>".repeat(500_000)), 1);
    let groups = (100..150).map(|id| format!("<object id=\"{id}\"><components>{}</components></object>", "<component objectid=\"2\"/>".repeat(40)));
    let items: String = (100..150).map(|id| format!("<item objectid=\"{id}\"/>")).collect();
    let nested = model
        .replacen(part.trim_end_matches("/>"), &format!("{}{}", part.repeat(900), part.trim_end_matches("/>")), 1)
        .replacen("</resources>", &format!("{}</resources>", groups.collect::<String>()), 1)
        .replacen("</build>", &format!("{items}</build>"), 1);
    let paint = |number: u32| format!("<triangle v1=\"0\" v2=\"1\" v3=\"2\" paint_color=\"{number:020X}\"/>");
    let paints: String = (0..1_400_000).map(paint).collect();
    let painted = model.replacen("</resources>", &format!("<object id=\"9\"><mesh><vertices/><triangles>{paints}</triangles></mesh></object></resources>"), 1);
    for (name, text) in [("items", many_items), ("parts", nested), ("paint", painted)] {
        let mut package = sample.clone();
        package.set("3D/3dmodel.model", text.into_bytes());
        let result = load(package);
        assert!(matches!(result, Err(LoadError::Package(slicer_package::PackageError::LimitExceeded { .. }))), "{name}: {:?}", result.map(|_| ()));
    }
    let mut package = sample.clone();
    package.set("Metadata/project_settings.config", vec![b' '; 17 << 20]);
    assert!(matches!(load(package), Err(LoadError::Package(slicer_package::PackageError::LimitExceeded { .. }))));
    assert!(start.elapsed().as_secs() < 20);
}

#[test]
fn a_project_too_large_to_open_again_is_not_saved_as_if_it_were_fine() {
    let package = Sample::default().package();
    let size: u64 = package.entries().filter(|entry| entry.ends_with(".model")).filter_map(|entry| package.size(entry)).sum();
    assert!(crate::save::check_model_text(&package, size).is_ok());
    let refused = crate::save::check_model_text(&package, size - 1);
    assert!(matches!(refused, Err(SaveError::Package(slicer_package::PackageError::LimitExceeded { .. }))));
}
