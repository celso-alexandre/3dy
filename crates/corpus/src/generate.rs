use std::fmt::Write as _;
use std::io::{Cursor, Write as _};

use serde_json::{Map, Value, json};

use crate::leaves::{self, Area};
use crate::random::Random;
use crate::reader::{IDENTITY, Matrix, columns};

pub struct Filament {
    pub color: String,
    pub kind: String,
    pub preset: String,
}

#[derive(Clone, Default)]
pub struct ScenePart {
    pub mesh: usize,
    pub kind: &'static str,
    pub name: String,
    pub extruder: Option<u32>,
    pub metadata: Vec<(String, String)>,
    pub children: String,
    pub transform: Option<Matrix>,
}

#[derive(Clone, Default)]
pub struct SceneObject {
    pub name: String,
    pub extruder: Option<u32>,
    pub metadata: Vec<(String, String)>,
    pub children: String,
    pub parts: Vec<ScenePart>,
}

#[derive(Clone)]
pub struct Position {
    pub object: usize,
    pub at: [f64; 2],
    pub turn: Matrix,
    pub printable: bool,
    pub listed: bool,
}

#[derive(Clone, Default)]
pub struct ScenePlate {
    pub label: String,
    pub metadata: Vec<(String, String)>,
    pub pieces: Vec<Position>,
}

#[derive(Default)]
pub struct SceneMesh {
    pub sides: usize,
    pub paint: Vec<(&'static str, usize, String)>,
}

pub struct Scene {
    pub application: String,
    pub bed: Option<[u32; 2]>,
    pub filaments: Vec<Filament>,
    pub meshes: Vec<SceneMesh>,
    pub objects: Vec<SceneObject>,
    pub plates: Vec<ScenePlate>,
    pub outside: Vec<Position>,
    pub model_metadata: Vec<(String, String)>,
    pub project: Map<String, Value>,
    pub extra: Vec<(String, Vec<u8>)>,
    pub settings_tail: String,
    pub with_settings: bool,
    pub with_project: bool,
    pub inline: bool,
    pub nested: bool,
    pub odd_markup: bool,
    pub unknown_markup: bool,
    pub stored: bool,
    pub folders: bool,
}

pub fn place(object: usize, x: f64, y: f64) -> Position {
    Position { object, at: [x, y], turn: IDENTITY, printable: true, listed: true }
}

pub fn part(mesh: usize, kind: &'static str, name: &str, extruder: Option<u32>) -> ScenePart {
    ScenePart { mesh, kind, name: name.to_owned(), extruder, ..ScenePart::default() }
}

pub fn object(name: &str, extruder: Option<u32>, parts: Vec<ScenePart>) -> SceneObject {
    SceneObject { name: name.to_owned(), extruder, parts, ..SceneObject::default() }
}

fn pairs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
}

pub fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn numbers(matrix: &Matrix) -> String {
    matrix.iter().map(ToString::to_string).collect::<Vec<_>>().join(" ")
}

impl Scene {
    pub fn basic(filaments: usize) -> Self {
        let palette = ["#FFFFFF", "#1A1A1AFF", "#C12E1F", "#0A2989", "#F4EE2A", "#00AE42", "#8B5A2B", "#FF6A13", "#5E43B7", "#A6A9AA"];
        let filaments = (0..filaments)
            .map(|index| Filament {
                color: palette.get(index).map_or_else(|| format!("#{:06X}", index * 7919 % 0xFF_FFFF), |color| (*color).to_owned()),
                kind: "PLA".to_owned(),
                preset: format!("Generic PLA {}", index + 1),
            })
            .collect();
        Self {
            application: "BambuStudio-02.08.02.61".to_owned(),
            bed: Some([256, 256]),
            filaments,
            meshes: vec![SceneMesh { sides: 12, ..SceneMesh::default() }],
            objects: vec![object("Piece", Some(1), vec![part(0, "normal_part", "Body", None)])],
            plates: vec![ScenePlate { label: "First".to_owned(), pieces: vec![place(0, 100.0, 110.0)], ..ScenePlate::default() }],
            outside: Vec::new(),
            model_metadata: pairs(&[("Title", "Sample"), ("Designer", "Nobody"), ("License", "")]),
            project: Map::new(),
            extra: Vec::new(),
            settings_tail: String::new(),
            with_settings: true,
            with_project: true,
            inline: false,
            nested: false,
            odd_markup: false,
            unknown_markup: false,
            stored: false,
            folders: false,
        }
    }

    fn mesh(&self, index: usize, output: &mut String) {
        let mesh = &self.meshes[index];
        let sides = mesh.sides.max(3);
        let q = if self.odd_markup { '\'' } else { '"' };
        output.push_str("   <mesh>\n    <vertices>\n");
        let mut vertex = |x: f64, y: f64, z: f64| {
            let (x, y, z) = (x as f32, y as f32, z as f32);
            let _ = if self.odd_markup {
                writeln!(output, "     <vertex z = {q}{z:e}{q}\n x={q}{x:e}{q} y={q}{y:e}{q} ></vertex>")
            } else {
                writeln!(output, "     <vertex x={q}{x}{q} y={q}{y}{q} z={q}{z}{q}/>")
            };
        };
        vertex(0.0, 0.0, -10.0);
        for ring in 1..sides {
            let height = -10.0 + 20.0 * ring as f64 / sides as f64;
            let radius = (100.0 - height * height).max(0.0).sqrt() * (1.0 + 0.1 * index as f64);
            for step in 0..sides {
                let angle = std::f64::consts::TAU * step as f64 / sides as f64;
                vertex(radius * angle.cos(), radius * angle.sin(), height);
            }
        }
        vertex(0.0, 0.0, 10.0);
        output.push_str("    </vertices>\n    <triangles>\n");
        let at = |ring: usize, step: usize| 1 + (ring - 1) * sides + step % sides;
        let mut triangles = Vec::new();
        for step in 0..sides {
            triangles.push([0, at(1, step + 1), at(1, step)]);
            for ring in 1..sides - 1 {
                triangles.push([at(ring, step), at(ring, step + 1), at(ring + 1, step)]);
                triangles.push([at(ring, step + 1), at(ring + 1, step + 1), at(ring + 1, step)]);
            }
            triangles.push([at(sides - 1, step), at(sides - 1, step + 1), 1 + (sides - 1) * sides]);
        }
        for (position, [first, second, third]) in triangles.iter().enumerate() {
            let _ = write!(output, "     <triangle v1={q}{first}{q} v2={q}{second}{q} v3={q}{third}{q}");
            for (channel, _, text) in mesh.paint.iter().filter(|(_, triangle, _)| *triangle == position) {
                let _ = write!(output, " {channel}={q}{text}{q}");
            }
            if self.unknown_markup && position % 7 == 0 {
                let _ = write!(output, " face_property={q}{position}{q} vendor:mark={q}keep{q}");
            }
            output.push_str("/>\n");
        }
        output.push_str("    </triangles>\n   </mesh>\n");
    }

    pub fn triangles(&self, mesh: usize) -> usize {
        let sides = self.meshes[mesh].sides.max(3);
        2 * sides * (sides - 1)
    }

    fn model_head(&self) -> String {
        let prefix = self.prefix();
        let vendor = if self.unknown_markup { " xmlns:vendor=\"urn:vendor:x\" vendor:flag=\"1\"" } else { "" };
        let start = if self.odd_markup { "\u{feff}<?xml version='1.0' encoding='utf-8' ?>\n<!-- a <model> in a comment -->" } else { "<?xml version=\"1.0\" encoding=\"UTF-8\"?>" };
        format!(
            "{start}\n<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:BambuStudio=\"http://schemas.bambulab.com/package/2021\" xmlns:{prefix}=\"http://schemas.microsoft.com/3dmanufacturing/production/2015/06\"{vendor} requiredextensions=\"{prefix}\">\n"
        )
    }

    fn prefix(&self) -> &'static str {
        if self.odd_markup { "prod" } else { "p" }
    }

    fn mesh_id(index: usize) -> usize {
        index + 1
    }

    fn object_id(&self, index: usize) -> usize {
        100 + index * 3
    }

    fn model(&self) -> (String, Vec<(String, String)>) {
        let prefix = self.prefix();
        let mut main = self.model_head();
        let _ = writeln!(main, " <metadata name=\"Application\">{}</metadata>\n <metadata name=\"BambuStudio:3mfVersion\">1</metadata>", self.application);
        for (name, value) in &self.model_metadata {
            let _ = writeln!(main, " <metadata name=\"{}\">{}</metadata>", escape(name), escape(value));
        }
        if self.odd_markup {
            main.push_str(" <metadata name=\"Description\"><![CDATA[<b>bold & raw</b>]]></metadata>\n");
        }
        if self.unknown_markup {
            main.push_str(" <metadata name=\"vendor:Note\" preserve=\"1\" type=\"xs:string\">keep me</metadata>\n");
        }
        main.push_str(" <resources>\n");
        if self.unknown_markup {
            main.push_str("  <vendor:extra id=\"7\"><vendor:inner a=\"b\">text</vendor:inner></vendor:extra>\n");
        }
        let mut entries = Vec::new();
        for index in 0..self.meshes.len() {
            let mut shape = String::new();
            let id = Self::mesh_id(index);
            let _ = writeln!(shape, "  <object id=\"{id}\" {prefix}:UUID=\"{id:08x}-81cb-4c03-9d28-80fed5dfa1dc\" type=\"model\">");
            self.mesh(index, &mut shape);
            shape.push_str("  </object>\n");
            if self.inline {
                main.push_str(&shape);
            } else {
                let mut content = self.model_head();
                content.push_str(" <metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n <resources>\n");
                content.push_str(&shape);
                content.push_str(" </resources>\n <build/>\n</model>\n");
                entries.push((format!("3D/Objects/object_{id}.model"), content));
            }
        }
        if self.nested {
            for index in 0..self.meshes.len() {
                let path = if self.inline { String::new() } else { format!(" {prefix}:path=\"/3D/Objects/object_{}.model\"", index + 1) };
                let _ = writeln!(
                    main,
                    "  <object id=\"{}\" type=\"model\"><components><component{path} objectid=\"{}\" transform=\"0 1 0 -1 0 0 0 0 1 3 4 5\"/></components></object>",
                    50 + index,
                    index + 1
                );
            }
        }
        for (index, object) in self.objects.iter().enumerate() {
            let id = self.object_id(index);
            let note = if self.unknown_markup { " vendor:origin=\"scan\"" } else { "" };
            let _ = writeln!(main, "  <object id=\"{id}\" {prefix}:UUID=\"{id:08x}-61cb-4c03-9d28-80fed5dfa1dc\" type=\"model\"{note}>\n   <components>");
            for part in &object.parts {
                let (target, path) = if self.nested {
                    (50 + part.mesh, String::new())
                } else if self.inline {
                    (part.mesh + 1, String::new())
                } else {
                    (part.mesh + 1, format!(" {prefix}:path=\"/3D/Objects/object_{}.model\"", part.mesh + 1))
                };
                let _ = writeln!(main, "    <component{path} objectid=\"{target}\" transform=\"{}\"/>", numbers(&part.transform.unwrap_or(IDENTITY)));
            }
            main.push_str("   </components>\n  </object>\n");
        }
        main.push_str(" </resources>\n <build>\n");
        let columns = columns(self.plates.len().max(1));
        let bed = self.bed.unwrap_or([256, 256]).map(f64::from);
        let plates = self.plates.iter().enumerate().flat_map(|(index, plate)| {
            let origin = [(index % columns) as f64 * bed[0] * 1.2, -((index / columns) as f64) * bed[1] * 1.2];
            plate.pieces.iter().map(move |piece| (piece, origin))
        });
        for (piece, origin) in plates.chain(self.outside.iter().map(|piece| (piece, [0.0; 2]))) {
            let mut matrix = piece.turn;
            matrix[9] = piece.at[0] + origin[0];
            matrix[10] = piece.at[1] + origin[1];
            matrix[11] = 10.0;
            let note = if self.unknown_markup { " vendor:tag=\"x\"" } else { "" };
            let _ = writeln!(
                main,
                "  <item objectid=\"{}\" transform=\"{}\" printable=\"{}\"{note}/>",
                self.object_id(piece.object),
                numbers(&matrix),
                u8::from(piece.printable)
            );
        }
        main.push_str(" </build>\n");
        if self.unknown_markup {
            main.push_str(" <vendor:after>tail</vendor:after>\n");
        }
        main.push_str("</model>\n");
        (main, entries)
    }

    fn settings(&self) -> String {
        let mut output = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
        let metadata = |output: &mut String, pad: &str, key: &str, value: &str| {
            let _ = writeln!(output, "{pad}<metadata key=\"{}\" value=\"{}\"/>", escape(key), escape(value));
        };
        for (index, object) in self.objects.iter().enumerate() {
            let _ = writeln!(output, "  <object id=\"{}\">", self.object_id(index));
            metadata(&mut output, "    ", "name", &object.name);
            if let Some(extruder) = object.extruder {
                metadata(&mut output, "    ", "extruder", &extruder.to_string());
            }
            for (key, value) in &object.metadata {
                metadata(&mut output, "    ", key, value);
            }
            output.push_str(&object.children);
            for part in &object.parts {
                let id = part.mesh + 1;
                let _ = writeln!(output, "    <part id=\"{id}\" subtype=\"{}\">", part.kind);
                metadata(&mut output, "      ", "name", &part.name);
                metadata(&mut output, "      ", "matrix", "1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1");
                metadata(&mut output, "      ", "source_file", "source.stl");
                if let Some(extruder) = part.extruder {
                    metadata(&mut output, "      ", "extruder", &extruder.to_string());
                }
                for (key, value) in &part.metadata {
                    metadata(&mut output, "      ", key, value);
                }
                output.push_str(&part.children);
                let _ = writeln!(output, "      <mesh_stat face_count=\"{}\" edges_fixed=\"0\" degenerate_facets=\"0\" facets_removed=\"0\" facets_reversed=\"0\" backwards_edges=\"0\"/>\n    </part>", self.triangles(part.mesh));
            }
            output.push_str("  </object>\n");
        }
        let mut counts = vec![0; self.objects.len()];
        let ones = vec!["1"; self.filaments.len()].join(" ");
        for (index, plate) in self.plates.iter().enumerate() {
            output.push_str("  <plate>\n");
            metadata(&mut output, "    ", "plater_id", &(index + 1).to_string());
            metadata(&mut output, "    ", "plater_name", &plate.label);
            if !plate.metadata.iter().any(|(key, _)| key == "locked") {
                metadata(&mut output, "    ", "locked", "false");
            }
            metadata(&mut output, "    ", "filament_map_mode", "Auto For Flush");
            metadata(&mut output, "    ", "filament_maps", &ones);
            for (key, value) in &plate.metadata {
                metadata(&mut output, "    ", key, value);
            }
            for piece in &plate.pieces {
                let instance = counts[piece.object];
                counts[piece.object] += 1;
                if piece.listed {
                    let _ = writeln!(
                        output,
                        "    <model_instance>\n      <metadata key=\"object_id\" value=\"{}\"/>\n      <metadata key=\"instance_id\" value=\"{instance}\"/>\n      <metadata key=\"identify_id\" value=\"{}\"/>\n    </model_instance>",
                        self.object_id(piece.object),
                        1000 + index * 100 + instance
                    );
                }
            }
            output.push_str("  </plate>\n");
        }
        output.push_str(&self.settings_tail);
        output.push_str("</config>\n");
        output
    }

    fn project_settings(&self) -> Value {
        let count = self.filaments.len();
        let list = |value: &str| json!(vec![value; count]);
        let mut project = Map::new();
        for (key, value) in [
            ("layer_height", "0.2"),
            ("initial_layer_print_height", "0.2"),
            ("wall_loops", "2"),
            ("top_shell_layers", "5"),
            ("bottom_shell_layers", "3"),
            ("sparse_infill_density", "15%"),
            ("sparse_infill_pattern", "grid"),
            ("enable_support", "0"),
            ("support_type", "tree(auto)"),
            ("support_filament", "0"),
            ("support_interface_filament", "0"),
            ("wall_filament", "0"),
            ("sparse_infill_filament", "0"),
            ("solid_infill_filament", "0"),
            ("brim_type", "auto_brim"),
            ("brim_width", "5"),
            ("seam_position", "aligned"),
            ("enable_prime_tower", "1"),
            ("prime_tower_width", "35"),
            ("travel_jerk", "9"),
            ("flush_into_infill", "0"),
            ("flush_into_objects", "0"),
            ("flush_into_support", "1"),
            ("curr_bed_type", "Textured PEI Plate"),
            ("print_sequence", "by layer"),
            ("print_settings_id", "0.20mm Standard @BBL A1M"),
            ("printer_settings_id", "Bambu Lab A1 mini 0.4 nozzle"),
            ("printer_model", "Bambu Lab A1 mini"),
            ("printer_variant", "0.4"),
            ("printable_height", "180"),
            ("machine_start_gcode", ";start \"quoted\"\nG28\n"),
            ("machine_pause_gcode", "M400 U1"),
            ("from", "project"),
            ("name", "project_settings"),
            ("version", "02.08.02.61"),
            ("filename_format", "{input_filename_base}.gcode"),
        ] {
            project.insert(key.to_owned(), json!(value));
        }
        if let Some([width, depth]) = self.bed {
            project.insert("printable_area".to_owned(), json!(["0x0", format!("{width}x0"), format!("{width}x{depth}"), format!("0x{depth}")]));
        }
        project.insert("nozzle_diameter".to_owned(), json!(["0.4"]));
        project.insert("outer_wall_speed".to_owned(), json!(["200"]));
        project.insert("travel_speed".to_owned(), json!(["700"]));
        project.insert("flush_multiplier".to_owned(), json!(["1"]));
        let field = |pick: fn(&Filament) -> &String| json!(self.filaments.iter().map(pick).collect::<Vec<_>>());
        project.insert("filament_colour".to_owned(), field(|filament| &filament.color));
        project.insert("filament_multi_colour".to_owned(), field(|filament| &filament.color));
        project.insert("filament_type".to_owned(), field(|filament| &filament.kind));
        project.insert("filament_settings_id".to_owned(), field(|filament| &filament.preset));
        for (key, value) in [
            ("filament_colour_type", "1"),
            ("filament_ids", "GFL99"),
            ("filament_map", "1"),
            ("filament_density", "1.24"),
            ("filament_diameter", "1.75"),
            ("filament_cost", "24.99"),
            ("filament_flow_ratio", "0.98"),
            ("filament_max_volumetric_speed", "21"),
            ("filament_vendor", "Generic"),
            ("filament_start_gcode", "; filament start\n"),
            ("nozzle_temperature", "220"),
            ("nozzle_temperature_initial_layer", "225"),
            ("textured_plate_temp", "65"),
            ("textured_plate_temp_initial_layer", "65"),
            ("fan_max_speed", "80"),
        ] {
            project.insert(key.to_owned(), list(value));
        }
        let matrix: Vec<String> = (0..count * count).map(|cell| if cell % (count + 1) == 0 { "0".to_owned() } else { (100 + cell * 7 % 500).to_string() }).collect();
        project.insert("flush_volumes_matrix".to_owned(), json!(matrix));
        project.insert("flush_volumes_vector".to_owned(), json!(vec!["140"; count * 2]));
        project.insert("different_settings_to_system".to_owned(), json!(vec![""; count + 2]));
        project.insert("inherits_group".to_owned(), json!(vec![""; count + 2]));
        project.insert("wipe_tower_x".to_owned(), json!(vec!["15"; self.plates.len().max(1)]));
        project.insert("wipe_tower_y".to_owned(), json!(vec!["220"; self.plates.len().max(1)]));
        for (key, value) in &self.project {
            project.insert(key.clone(), value.clone());
        }
        Value::Object(project)
    }

    pub fn entries(&self) -> Vec<(String, Vec<u8>)> {
        let (main, shapes) = self.model();
        let mut entries = vec![
            (
                "[Content_Types].xml".to_owned(),
                b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\n <Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/>\n <Default Extension=\"model\" ContentType=\"application/vnd.ms-package.3dmanufacturing-3dmodel+xml\"/>\n <Default Extension=\"png\" ContentType=\"image/png\"/>\n</Types>\n".to_vec(),
            ),
            (
                "_rels/.rels".to_owned(),
                b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n <Relationship Target=\"/3D/3dmodel.model\" Id=\"rel-1\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>\n</Relationships>\n".to_vec(),
            ),
            ("3D/3dmodel.model".to_owned(), main.into_bytes()),
        ];
        if !shapes.is_empty() {
            let mut relations = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n");
            for (index, (name, content)) in shapes.into_iter().enumerate() {
                let _ = writeln!(relations, " <Relationship Target=\"/{name}\" Id=\"rel-{}\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>", index + 1);
                entries.push((name, content.into_bytes()));
            }
            relations.push_str("</Relationships>\n");
            entries.push(("3D/_rels/3dmodel.model.rels".to_owned(), relations.into_bytes()));
        }
        if self.with_settings {
            entries.push(("Metadata/model_settings.config".to_owned(), self.settings().into_bytes()));
        }
        if self.with_project {
            let project = serde_json::to_vec_pretty(&self.project_settings()).unwrap_or_default();
            entries.push(("Metadata/project_settings.config".to_owned(), project));
        }
        entries.extend(self.extra.iter().cloned());
        entries
    }

    pub fn file(&self) -> Vec<u8> {
        pack(&self.entries(), self.stored, self.folders)
    }
}

pub fn pack(entries: &[(String, Vec<u8>)], stored: bool, folders: bool) -> Vec<u8> {
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let method = if stored { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
    let options = zip::write::SimpleFileOptions::default().compression_method(method);
    if folders {
        let _ = writer.add_directory("3D/", options);
        let _ = writer.add_directory("Metadata/", options);
    }
    for (name, content) in entries {
        if writer.start_file(name.as_str(), options).is_ok() {
            let _ = writer.write_all(content);
        }
    }
    writer.finish().map(Cursor::into_inner).unwrap_or_default()
}

pub fn repack(file: &[u8], changed: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(file)).map_err(|error| error.to_string())?;
    let mut writer = zip::ZipWriter::new(Cursor::new(Vec::with_capacity(file.len())));
    let options = zip::write::SimpleFileOptions::default();
    for index in 0..archive.len() {
        let entry = archive.by_index_raw(index).map_err(|error| error.to_string())?;
        let name = entry.name().map(std::borrow::Cow::into_owned).unwrap_or_default();
        match changed.iter().find(|(known, _)| *known == name) {
            Some((name, content)) => {
                writer.start_file(name.as_str(), options).map_err(|error| error.to_string())?;
                writer.write_all(content).map_err(|error| error.to_string())?;
            }
            None => writer.raw_copy_file(entry).map_err(|error| error.to_string())?,
        }
    }
    writer.finish().map(Cursor::into_inner).map_err(|error| error.to_string())
}

fn random_area(random: &mut Random, states: u32, depth: usize) -> Area {
    if depth < 5 && random.chance(if depth == 0 { 60 } else { 30 }) {
        let children = 2 + random.below(3);
        return Area::Split { side: random.below(3) as u8, children: (0..children).map(|_| random_area(random, states, depth + 1)).collect() };
    }
    Area::Whole(random.below(states as usize + 1) as u32)
}

pub fn paint(scene: &mut Scene, mesh: usize, channel: &'static str, states: u32, random: &mut Random) {
    for triangle in 0..scene.triangles(mesh) {
        if random.chance(55) {
            let text = leaves::write(&random_area(random, states, 0));
            scene.meshes[mesh].paint.push((channel, triangle, text));
        }
    }
}

fn plates(scene: &mut Scene, count: usize) {
    scene.plates = (0..count)
        .map(|index| ScenePlate {
            label: format!("Plate {}", index + 1),
            pieces: vec![place(index % scene.objects.len(), 90.0 + index as f64, 120.0)],
            ..ScenePlate::default()
        })
        .collect();
}

fn several_objects(scene: &mut Scene, count: usize) {
    scene.meshes = (0..count).map(|index| SceneMesh { sides: 8 + index % 5, ..SceneMesh::default() }).collect();
    let colors = scene.filaments.len() as u32;
    scene.objects = (0..count)
        .map(|index| object(&format!("Piece {index}"), Some(index as u32 % colors + 1), vec![part(index, "normal_part", &format!("Body {index}"), None)]))
        .collect();
}

pub const RECIPES: [&str; 42] = [
    "plain", "core-only", "no-plates", "seven-plates", "labels", "painted", "paint-32", "paint-above-list", "paint-broken", "part-kinds", "object-settings",
    "part-settings", "filament-keys", "layer-heights", "layer-ranges", "brim-ears", "cut", "other-paint", "layer-changes", "text", "svg", "vendor-entries",
    "unknown-markup", "object-on-two-plates", "shared-mesh", "nested", "twin-filaments", "uneven-variants", "mirrored", "unprintable-locked", "empty-plates",
    "sliced", "auxiliaries", "odd-markup", "stored", "anycubic", "forty-filaments", "outside", "no-bed", "plate-settings", "short-listing", "extruder-above-list",
];

pub fn build(recipe: &str) -> Option<Scene> {
    let mut random = Random::from_text(recipe);
    let mut scene = Scene::basic(4);
    several_objects(&mut scene, 3);
    plates(&mut scene, 2);
    scene.plates[0].pieces.push(place(2, 180.0, 60.0));
    let range = |id: usize, filament: u32| {
        format!("<object id=\"{id}\">\n<range min_z=\"1\" max_z=\"3.5\">\n<option opt_key=\"extruder\">{filament}</option>\n<option opt_key=\"layer_height\">0.12</option>\n</range>\n</object>\n")
    };
    match recipe {
        "plain" => scene = Scene::basic(1),
        "core-only" => {
            scene = Scene::basic(1);
            scene.application = "Other 1.0".to_owned();
            (scene.with_settings, scene.with_project, scene.inline) = (false, false, true);
        }
        "no-plates" => {
            scene.plates.clear();
            scene.outside = vec![place(0, 60.0, 60.0), place(1, 120.0, 120.0), place(2, 200.0, 200.0)];
        }
        "seven-plates" => {
            several_objects(&mut scene, 5);
            plates(&mut scene, 7);
        }
        "labels" => {
            plates(&mut scene, 4);
            scene.plates[0].label = "Coração & \"Olhos\" <3 'x' ção 🦊".to_owned();
            scene.plates[1].label = String::new();
            scene.plates[2].label = "Same".to_owned();
            scene.plates[3].label = "Same".to_owned();
            scene.objects[0].name = "Tigrão & cia <1>".to_owned();
        }
        "painted" => (0..3).for_each(|mesh| paint(&mut scene, mesh, "paint_color", 4, &mut random)),
        "paint-32" => {
            scene.filaments = Scene::basic(32).filaments;
            paint(&mut scene, 0, "paint_color", 32, &mut random);
        }
        "paint-above-list" => paint(&mut scene, 0, "paint_color", 6, &mut random),
        "paint-broken" => {
            paint(&mut scene, 0, "paint_color", 4, &mut random);
            scene.meshes[0].paint.extend([("paint_color", 1, "C".to_owned()), ("paint_color", 5, "zz".to_owned()), ("paint_color", 9, "4444".to_owned())]);
            let mut seen = std::collections::BTreeSet::new();
            scene.meshes[0].paint.reverse();
            scene.meshes[0].paint.retain(|(_, triangle, _)| seen.insert(*triangle));
        }
        "part-kinds" => {
            several_objects(&mut scene, 6);
            let kinds = ["normal_part", "negative_part", "modifier_part", "support_blocker", "support_enforcer", "future_part"];
            let parts = kinds.iter().enumerate().map(|(index, kind)| ScenePart {
                transform: Some([0.5, 0.0, 0.0, 0.0, 0.5, 0.0, 0.0, 0.0, 0.5, index as f64, 2.0, 1.0]),
                ..part(index, kind, kind, Some(index as u32 % 4))
            });
            scene.objects = vec![object("Many kinds", Some(2), parts.collect())];
            plates(&mut scene, 2);
        }
        "object-settings" => {
            scene.objects[0].metadata = pairs(&[("layer_height", "0.12"), ("enable_support", "1"), ("some_future_setting", "abc")]);
            scene.objects[1].metadata = pairs(&[("wall_loops", "5"), ("module", "vendor-module")]);
        }
        "part-settings" => {
            scene.objects[0].parts.push(ScenePart { metadata: pairs(&[("sparse_infill_density", "80%"), ("wall_loops", "6")]), ..part(1, "modifier_part", "Dense", None) });
        }
        "filament-keys" => {
            scene.objects[0].metadata = pairs(&[("support_filament", "3"), ("support_interface_filament", "4"), ("wall_filament", "2")]);
            scene.objects[1].parts[0].metadata = pairs(&[("outer_wall_filament_id", "4"), ("sparse_infill_filament", "1")]);
            scene.project.insert("support_filament".to_owned(), json!("2"));
        }
        "layer-heights" => {
            let line = |id: usize| format!("object_id={id}|0;0.2;1.5;0.{};20;0.2\n", id + 7);
            scene.extra.push(("Metadata/layer_heights_profile.txt".to_owned(), format!("{}{}", line(1), line(3)).into_bytes()));
        }
        "layer-ranges" => {
            let content = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n{}{}</objects>\n", range(1, 3), range(2, 4));
            scene.extra.push(("Metadata/layer_config_ranges.xml".to_owned(), content.into_bytes()));
        }
        "brim-ears" => scene.extra.push(("Metadata/brim_ear_points.txt".to_owned(), b"brim_points_format_version=0\nobject_id=2|1.5 2.5 -10 5 3 4 -10 5\n".to_vec())),
        "cut" => {
            let content = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<objects>\n <object id=\"1\">\n  <cut_id id=\"77\" check_sum=\"2\" connectors_cnt=\"1\"/>\n  <connectors>\n   <connector volume_id=\"0\" type=\"0\" r_tolerance=\"0.1\" h_tolerance=\"0.2\"/>\n  </connectors>\n </object>\n <object id=\"2\">\n  <cut_id id=\"77\" check_sum=\"2\" connectors_cnt=\"1\"/>\n </object>\n</objects>\n";
            scene.extra.push(("Metadata/cut_information.xml".to_owned(), content.as_bytes().to_vec()));
        }
        "other-paint" => {
            for (mesh, channel) in [(0, "paint_supports"), (1, "paint_seam"), (2, "paint_fuzzy_skin"), (0, "paint_color")] {
                paint(&mut scene, mesh, channel, if channel == "paint_color" { 4 } else { 2 }, &mut random);
            }
        }
        "layer-changes" => {
            let content = "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<custom_gcodes_per_layer>\n<plate>\n<plate_info id=\"1\"/>\n<layer top_z=\"2.4\" type=\"1\" extruder=\"1\" color=\"\" extra=\"\" gcode=\"M400 U1\"/>\n<layer top_z=\"4\" type=\"2\" extruder=\"3\" color=\"#C12E1F\" extra=\"\" gcode=\"tool_change\"/>\n<mode value=\"MultiExtruder\"/>\n</plate>\n<plate>\n<plate_info id=\"2\"/>\n<layer top_z=\"5\" type=\"4\" extruder=\"1\" color=\"\" extra=\"M117 &quot;hi&quot;\" gcode=\"M117 &quot;hi&quot;\"/>\n<mode value=\"MultiExtruder\"/>\n</plate>\n</custom_gcodes_per_layer>\n";
            scene.extra.push(("Metadata/custom_gcode_per_layer.xml".to_owned(), content.as_bytes().to_vec()));
        }
        "text" => {
            scene.objects[0].parts[0].children = "      <text_info text=\"Olá &amp; irmão\" font_name=\"Noto\" font_index=\"0\" font_size=\"10\" thickness=\"2\" bold=\"1\" hit_mesh=\"0\"/>\n".to_owned();
        }
        "svg" => {
            scene.objects[0].parts[0].children = "      <slic3rpe:shape filepath=\"logo.svg\" filepath3mf=\"3D/logo.svg\" scale=\"0.01\" depth=\"3\" transform=\"1 0 0 0 0 1 0 0 0 0 1 0\"/>\n".to_owned();
            scene.extra.push(("3D/logo.svg".to_owned(), b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec()));
        }
        "vendor-entries" => {
            for name in ["Metadata/orca_cad.bin", "Metadata/creality.config", "Metadata/plate_1.png", "Vendor/deep/x.bin", "Metadata/process_settings_1.config", "loose.txt"] {
                scene.extra.push((name.to_owned(), format!("{name} \0\u{1}\u{2}").into_bytes()));
            }
        }
        "unknown-markup" => {
            scene.unknown_markup = true;
            scene.objects[0].children = "    <future_block a=\"1\"><inner b=\"2\">words</inner></future_block>\n".to_owned();
            scene.objects[1].parts[0].children = "      <future_part_block c=\"3\"/>\n".to_owned();
            scene.plates[0].metadata = pairs(&[("future_plate_key", "kept?")]);
            scene.settings_tail = "  <assemble>\n   <assemble_item object_id=\"100\" instance_id=\"0\" transform=\"1 0 0 0 1 0 0 0 1 9 9 9\" offset=\"0 0 0\"/>\n  </assemble>\n  <future_section x=\"y\"/>\n".to_owned();
            scene.project.insert("future_setting".to_owned(), json!({"nested": [1, 2.5, null, true]}));
            scene.project.insert("future_list".to_owned(), json!(["a", "b", "c"]));
        }
        "object-on-two-plates" => {
            paint(&mut scene, 0, "paint_color", 4, &mut random);
            scene.plates[1].pieces = vec![place(0, 50.0, 50.0), place(1, 150.0, 150.0), place(0, 200.0, 60.0)];
        }
        "shared-mesh" => {
            scene.objects[1].parts[0].mesh = 0;
            scene.objects[2].parts[0].mesh = 0;
        }
        "nested" => scene.nested = true,
        "twin-filaments" => {
            let color = scene.filaments[0].color.clone();
            scene.filaments[1].color.clone_from(&color);
            scene.filaments[1].preset = scene.filaments[0].preset.clone();
            scene.filaments[2].color = color;
            scene.filaments[2].kind = "PETG".to_owned();
            paint(&mut scene, 0, "paint_color", 4, &mut random);
        }
        "uneven-variants" => {
            scene.project.insert("filament_self_index".to_owned(), json!(["1", "1", "2", "3", "3", "4"]));
            scene.project.insert("filament_flow_ratio".to_owned(), json!(["0.91", "0.92", "0.93", "0.94", "0.95", "0.96"]));
            scene.project.insert("nozzle_temperature".to_owned(), json!(["201", "202", "203", "204", "205", "206"]));
        }
        "mirrored" => {
            scene.plates[0].pieces[0].turn = [-1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];
            scene.plates[1].pieces[0].turn = [0.0, 1.5, 0.0, -1.5, 0.0, 0.0, 0.0, 0.0, 1.5, 0.0, 0.0, 0.0];
        }
        "unprintable-locked" => {
            scene.plates[0].pieces[0].printable = false;
            scene.plates[1].metadata = pairs(&[("locked", "true")]);
        }
        "empty-plates" => {
            plates(&mut scene, 5);
            scene.plates[1].pieces.clear();
            scene.plates[4].pieces.clear();
        }
        "sliced" => {
            scene.plates[0].metadata = pairs(&[("gcode_file", "Metadata/plate_1.gcode"), ("thumbnail_file", "Metadata/plate_1.png")]);
            scene.extra.push(("Metadata/plate_1.gcode".to_owned(), b"; header\nG28\nT0\n".to_vec()));
            scene.extra.push(("Metadata/plate_1.gcode.md5".to_owned(), b"0123456789ABCDEF".to_vec()));
            scene.extra.push(("Metadata/plate_1.png".to_owned(), b"\x89PNG fake".to_vec()));
            scene.extra.push(("Metadata/plate_1.json".to_owned(), b"{\"filament_ids\":[0,1]}".to_vec()));
            scene.extra.push(("Metadata/filament_sequence.json".to_owned(), b"{\"plate_1\":{\"sequence\":[1,2]}}".to_vec()));
            scene.extra.push(("Metadata/slice_info.config".to_owned(), b"<?xml version=\"1.0\"?>\n<config>\n <header>\n  <header_item key=\"X-BBL-Client-Version\" value=\"02.08.02.61\"/>\n </header>\n <plate>\n  <metadata key=\"index\" value=\"1\"/>\n  <filament id=\"1\" color=\"#FFFFFF\"/>\n </plate>\n</config>\n".to_vec()));
        }
        "auxiliaries" => {
            for name in ["Auxiliaries/Model Pictures/foto ção.webp", "Auxiliaries/Others/notes.txt", "Auxiliaries/.thumbnails/thumbnail_3mf.png"] {
                scene.extra.push((name.to_owned(), name.as_bytes().repeat(20)));
            }
        }
        "odd-markup" => {
            scene.odd_markup = true;
            paint(&mut scene, 0, "paint_color", 4, &mut random);
        }
        "stored" => (scene.stored, scene.folders) = (true, true),
        "anycubic" => {
            scene.application = "BambuStudio-2.0.0.6".to_owned();
            scene.project.insert("printer_model".to_owned(), json!("Anycubic Kobra X"));
            scene.project.insert("printer_settings_id".to_owned(), json!("Anycubic Kobra X 0.4 nozzle"));
            scene.project.insert("printer_flush_multiplier".to_owned(), json!("1"));
            scene.project.insert("flush_volumes_chan_multipliers".to_owned(), json!(["1", "1", "1", "1"]));
            scene.bed = Some([260, 260]);
            paint(&mut scene, 1, "paint_color", 4, &mut random);
        }
        "forty-filaments" => scene.filaments = Scene::basic(40).filaments,
        "outside" => scene.outside = vec![place(1, -150.0, 40.0), place(0, 400.0, 700.0)],
        "no-bed" => {
            scene.bed = None;
            scene.plates.truncate(1);
        }
        "plate-settings" => {
            scene.plates[0].metadata = pairs(&[("bed_type", "Cool Plate"), ("print_sequence", "by object"), ("spiral_mode", "true"), ("first_layer_print_sequence", "3 1")]);
        }
        "short-listing" => {
            for index in 0..8 {
                let mut piece = place(0, 30.0 + 25.0 * f64::from(index), 200.0);
                piece.listed = false;
                scene.plates[usize::from(index >= 4)].pieces.push(piece);
            }
        }
        "extruder-above-list" => {
            scene.objects[0].extruder = Some(9);
            scene.objects[1].extruder = Some(0);
            scene.objects[2].extruder = None;
        }
        _ => return None,
    }
    Some(scene)
}

pub fn mixture(seed: u64) -> Scene {
    let mut random = Random::new(seed);
    let mut scene = Scene::basic(1 + random.below(12));
    let colors = scene.filaments.len() as u32;
    let objects = 1 + random.below(6);
    several_objects(&mut scene, objects + 2);
    for index in 0..objects + 2 {
        if random.chance(60) {
            paint(&mut scene, index, "paint_color", colors, &mut random);
        }
        if random.chance(20) {
            paint(&mut scene, index, "paint_supports", 2, &mut random);
        }
    }
    for index in 0..scene.objects.len() {
        for extra in 0..random.below(3) {
            let kind = *random.pick(&["normal_part", "normal_part", "negative_part", "modifier_part"]);
            let extruder = random.chance(60).then(|| random.below(colors as usize + 1) as u32);
            let mesh = random.below(objects + 2);
            if scene.objects[index].parts.iter().all(|part| part.mesh != mesh) {
                scene.objects[index].parts.push(ScenePart {
                    transform: Some([1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, extra as f64 * 3.0, 1.0, 0.0]),
                    ..part(mesh, kind, &format!("Extra {extra}"), extruder)
                });
            }
        }
        if random.chance(30) {
            scene.objects[index].metadata = pairs(&[("wall_loops", "4"), ("support_filament", "1")]);
        }
    }
    let plates = 1 + random.below(6);
    let count = scene.objects.len();
    scene.plates = (0..plates)
        .map(|index| ScenePlate {
            label: if random.chance(30) { String::new() } else { format!("M{index}") },
            pieces: (0..random.below(5)).map(|step| place(random.below(count), 40.0 + 40.0 * step as f64, 60.0 + 9.0 * index as f64)).collect(),
            ..ScenePlate::default()
        })
        .collect();
    scene.nested = random.chance(10);
    scene.inline = random.chance(20);
    scene.odd_markup = random.chance(10);
    scene.unknown_markup = random.chance(30);
    scene
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reader::Facts;
    use crate::view::View;

    #[test]
    fn every_recipe_is_read_back() {
        for recipe in RECIPES {
            let scene = build(recipe).unwrap();
            let facts = Facts::from_bytes(scene.file()).unwrap_or_else(|error| panic!("{recipe}: {error}"));
            let view = View::of(&facts);
            assert_eq!(facts.items.len(), scene.plates.iter().map(|plate| plate.pieces.len()).sum::<usize>() + scene.outside.len(), "{recipe}");
            for (plate, seen) in scene.plates.iter().zip(&view.plates).filter(|_| scene.with_settings) {
                assert_eq!(plate.label, seen.label, "{recipe}");
                assert_eq!(plate.pieces.len(), seen.pieces.len(), "{recipe}");
                for (position, piece) in plate.pieces.iter().zip(&seen.pieces) {
                    assert!((position.at[0] - piece.transform[9]).abs() < 1e-6 && (position.at[1] - piece.transform[10]).abs() < 1e-6, "{recipe}");
                    assert_eq!(piece.parts.len(), scene.objects[position.object].parts.len(), "{recipe}");
                    assert_eq!(piece.name, scene.objects[position.object].name, "{recipe}");
                }
            }
        }
    }

    #[test]
    fn mixtures_are_read_back() {
        for seed in 0..60 {
            assert!(Facts::from_bytes(mixture(seed).file()).is_ok(), "{seed}");
        }
    }

    #[test]
    fn special_cases_reach_the_view() {
        let view = |recipe: &str| View::of(&Facts::from_bytes(build(recipe).unwrap().file()).unwrap());
        assert_eq!(view("paint-broken").broken_paint, 3);
        assert!(view("layer-ranges").pieces().any(|piece| piece.attachments.values().any(|value| value.starts_with("C12E1FFF"))));
        assert_eq!(view("extruder-above-list").plates[0].pieces[0].parts[0].color, "FFFFFFFF/PLA");
        assert_eq!(view("outside").unplaced.len(), 2);
        assert_eq!(view("layer-changes").plates[0].changes.len(), 2);
    }
}
