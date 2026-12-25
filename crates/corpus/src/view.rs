use std::collections::BTreeMap;

use crate::digest;
use crate::leaves;
use crate::reader::{Facts, IDENTITY, Matrix, Painted, PartRecord, columns, text};

pub type Values = BTreeMap<String, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct PartView {
    pub name: String,
    pub kind: String,
    pub vertices: usize,
    pub triangles: usize,
    pub geometry: String,
    pub bounds: [[f64; 3]; 2],
    pub transform: Matrix,
    pub color: String,
    pub paint: [String; 4],
    pub values: Values,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PieceView {
    pub name: String,
    pub transform: Matrix,
    pub printable: bool,
    pub values: Values,
    pub attachments: Values,
    pub parts: Vec<PartView>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlateView {
    pub label: String,
    pub plate_type: String,
    pub values: Values,
    pub palette: Vec<String>,
    pub changes: Vec<String>,
    pub pieces: Vec<PieceView>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct View {
    pub plates: Vec<PlateView>,
    pub unplaced: Vec<PieceView>,
    pub broken_paint: usize,
    pub missing_colors: usize,
    pub doubtful_places: usize,
    pub unknown_places: usize,
}

pub const REPLACED_BY_OBJECT: [&str; 3] = ["wall_filament", "sparse_infill_filament", "solid_infill_filament"];

pub const FILAMENT_KEYS: [&str; 18] = [
    "extruder",
    "wall_filament",
    "sparse_infill_filament",
    "solid_infill_filament",
    "support_filament",
    "support_interface_filament",
    "wipe_tower_filament",
    "outer_wall_filament_id",
    "inner_wall_filament_id",
    "sparse_infill_filament_id",
    "internal_solid_filament_id",
    "top_surface_filament_id",
    "bottom_surface_filament_id",
    "brim_filament_id",
    "wall_filament_id",
    "solid_infill_filament_id",
    "support_filament_id",
    "support_interface_filament_id",
];

const NOT_SETTINGS: [&str; 16] = [
    "name",
    "extruder",
    "module",
    "matrix",
    "source_file",
    "source_object_id",
    "source_volume_id",
    "source_offset_x",
    "source_offset_y",
    "source_offset_z",
    "source_in_inches",
    "source_in_meters",
    "mesh_shared",
    "uuid",
    "assembly_src_guid",
    "part_type",
];

pub fn color_text(raw: &str) -> String {
    let digits = raw.trim().trim_start_matches('#').to_ascii_uppercase();
    match digits.len() {
        6 => format!("{digits}FF"),
        _ => digits,
    }
}

pub fn paint_digest(painted: impl Iterator<Item = (u32, u32)>, texts: &[String], base: &str, name: &impl Fn(u32) -> String, broken: &mut usize) -> String {
    let resolved: Vec<String> = texts
        .iter()
        .map(|text| match leaves::read(text) {
            Some(area) => area.resolve(name),
            None => format!("broken {text}"),
        })
        .collect();
    let mut running = digest::Running::default();
    let mut any = false;
    for (triangle, code) in painted {
        let Some(resolved) = resolved.get(code as usize) else { continue };
        if resolved.starts_with("broken ") {
            *broken += 1;
        }
        if resolved == base {
            continue;
        }
        any = true;
        running.add(&triangle.to_le_bytes());
        running.add(resolved.as_bytes());
        running.add(b"\n");
    }
    if any { running.finish() } else { String::new() }
}

fn parts_missing(low: [f64; 3], high: [f64; 3]) -> bool {
    (0..3).any(|axis| low[axis] > high[axis])
}

fn settings(metadata: &BTreeMap<String, String>, name: &impl Fn(u32) -> String) -> Values {
    metadata
        .iter()
        .filter(|(key, _)| !key.is_empty() && !NOT_SETTINGS.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), resolve_setting(key, value, name)))
        .collect()
}

pub fn resolve_setting(key: &str, value: &str, name: &impl Fn(u32) -> String) -> String {
    match value.trim().parse::<u32>() {
        Ok(position) if position > 0 && FILAMENT_KEYS.contains(&key) => name(position),
        _ => value.to_owned(),
    }
}

pub fn bounds(low: [f32; 3], high: [f32; 3], transform: &Matrix) -> [[f64; 3]; 2] {
    let mut found = [[f64::INFINITY; 3], [f64::NEG_INFINITY; 3]];
    for corner in 0..8 {
        let corner = [0, 1, 2].map(|axis| f64::from(if corner >> axis & 1 == 0 { low[axis] } else { high[axis] }));
        for axis in 0..3 {
            let value = (0..3).map(|row| corner[row] * transform[row * 3 + axis]).sum::<f64>() + transform[9 + axis];
            found[0][axis] = found[0][axis].min(value);
            found[1][axis] = found[1][axis].max(value);
        }
    }
    found
}

impl View {
    pub fn of(facts: &Facts) -> Self {
        let colors: Vec<String> = facts.list("filament_colour").iter().map(|color| color_text(color)).collect();
        let kinds = facts.list("filament_type");
        let names = facts.list("filament_settings_id").len().max(colors.len());
        let name = |position: u32| -> String {
            match position.checked_sub(1).and_then(|index| colors.get(index as usize)) {
                Some(color) => format!("{color}/{}", kinds.get(position as usize - 1).map_or("", String::as_str)),
                None if colors.is_empty() => format!("filament {position}"),
                None => "missing".to_owned(),
            }
        };
        let base = |position: u32| if names > 0 && position as usize > names || position == 0 { 1 } else { position };
        let mut view = Self::default();
        let mut pieces: BTreeMap<u32, (PieceView, [[f64; 3]; 2])> = BTreeMap::new();
        for (index, object) in facts.order.iter().enumerate() {
            let piece = view.piece(facts, *object, index + 1, &name, &base);
            pieces.insert(*object, piece);
        }
        let bed = facts.bed();
        let count = facts.plates.len();
        let mut listed: BTreeMap<(u32, u32), usize> = BTreeMap::new();
        for (position, plate) in facts.plates.iter().enumerate() {
            for instance in &plate.instances {
                listed.entry(*instance).or_insert(position);
            }
            let plate_name = |key: &str| plate.metadata.get(key).cloned().unwrap_or_default();
            let mut values: Values = facts.project.iter().map(|(key, value)| (key.clone(), resolve_setting(key, &text(value), &name))).collect();
            for key in ["print_sequence", "spiral_mode"] {
                if let Some(value) = plate.metadata.get(key) {
                    values.insert(key.to_owned(), match value.as_str() { "true" => "1".to_owned(), "false" => "0".to_owned(), other => other.to_owned() });
                }
            }
            for key in ["wipe_tower_x", "wipe_tower_y"] {
                if let Some(value) = facts.list(key).get(position).or(facts.list(key).first()) {
                    values.insert(key.to_owned(), value.clone());
                }
            }
            let changes = facts
                .layer_changes
                .iter()
                .filter(|change| change.plate == position + 1)
                .map(|change| {
                    let color = if change.filament > 0 { name(change.filament) } else { String::new() };
                    format!("{} {} {color} {}", change.height, change.kind, change.extra)
                })
                .collect();
            view.plates.push(PlateView {
                label: plate_name("plater_name"),
                plate_type: plate.metadata.get("bed_type").cloned().unwrap_or_else(|| facts.project.get("curr_bed_type").map(text).unwrap_or_default()),
                values,
                palette: Vec::new(),
                changes,
                pieces: Vec::new(),
            });
        }
        let implicit = facts.plates.is_empty();
        if implicit && !facts.items.is_empty() {
            view.plates.push(PlateView {
                plate_type: facts.project.get("curr_bed_type").map(text).unwrap_or_default(),
                values: facts.project.iter().map(|(key, value)| (key.clone(), resolve_setting(key, &text(value), &name))).collect(),
                ..PlateView::default()
            });
        }
        let origin = |position: usize| -> [f64; 2] {
            let columns = columns(count.max(1));
            bed.map_or([0.0; 2], |bed| [(position % columns) as f64 * bed[0] * 1.2, -((position / columns) as f64) * bed[1] * 1.2])
        };
        for item in &facts.items {
            let Some((piece, size)) = pieces.get(&item.object) else { continue };
            let mut piece = piece.clone();
            piece.printable = item.printable;
            piece.transform = item.transform;
            let placed = bounds(size[0].map(|value| value as f32), size[1].map(|value| value as f32), &item.transform);
            let point = |axis: usize| (placed[0][axis] + placed[1][axis]) / 2.0;
            let touches = |position: &usize| {
                let origin = origin(*position);
                bed.is_none_or(|bed| (0..2).all(|axis| placed[1][axis] > origin[axis] && placed[0][axis] < origin[axis] + bed[axis]))
            };
            let located = bed.and_then(|bed| {
                (0..count).find(|position| {
                    let origin = origin(*position);
                    (0..2).all(|axis| (origin[axis]..=origin[axis] + bed[axis]).contains(&point(axis)))
                })
            });
            let listed = listed.get(&(item.object, item.instance)).copied();
            if let (Some(located), Some(listed)) = (located, listed)
                && located != listed
            {
                view.doubtful_places += 1;
            }
            let only = (implicit || bed.is_none() && count == 1).then_some(0);
            if bed.is_none() && (count > 1 || listed.is_none()) && !implicit {
                view.unknown_places += 1;
            }
            if listed.is_none() && located.is_none() && !implicit {
                view.doubtful_places += 1;
            }
            match located.or(listed.filter(touches)).or_else(|| (0..count).find(|position| bed.is_some() && touches(position))).or(only) {
                Some(position) => {
                    let origin = origin(position);
                    piece.transform[9] -= origin[0];
                    piece.transform[10] -= origin[1];
                    view.plates[position].pieces.push(piece);
                }
                None => view.unplaced.push(piece),
            }
        }
        view.missing_colors = view
            .pieces()
            .flat_map(|piece| &piece.parts)
            .filter(|part| part.color.starts_with("missing"))
            .count();
        view
    }

    pub fn pooled(&self) -> Self {
        let unplaced = self.pieces().map(|piece| PieceView { transform: IDENTITY, ..piece.clone() }).collect();
        let plates = self.plates.iter().map(|plate| PlateView { pieces: Vec::new(), ..plate.clone() }).collect();
        Self { plates, unplaced, ..Self::default() }
    }

    pub fn pieces(&self) -> impl Iterator<Item = &PieceView> {
        self.plates.iter().flat_map(|plate| &plate.pieces).chain(&self.unplaced)
    }

    fn piece(&mut self, facts: &Facts, object: u32, position: usize, name: &impl Fn(u32) -> String, base: &impl Fn(u32) -> u32) -> (PieceView, [[f64; 3]; 2]) {
        let empty = Default::default();
        let record = facts.objects.get(&object).unwrap_or(&empty);
        let shape_name = facts.shapes.get(&(facts.root.clone(), object)).map_or("", |shape| shape.name.as_str());
        let object_color = base(record.metadata.get("extruder").and_then(|value| value.trim().parse().ok()).unwrap_or(1));
        let leaves = facts.leaves(&facts.root, object);
        let mut low = [f64::INFINITY; 3];
        let mut high = [f64::NEG_INFINITY; 3];
        let mut parts = Vec::new();
        let mut attachments = Values::new();
        for (index, leaf) in leaves.iter().enumerate() {
            let Some(mesh) = facts.shapes.get(&(leaf.entry.clone(), leaf.object)).and_then(|shape| shape.mesh.as_ref()) else { continue };
            let bounds = bounds(mesh.low, mesh.high, &leaf.transform);
            for axis in 0..3 {
                low[axis] = low[axis].min(bounds[0][axis]);
                high[axis] = high[axis].max(bounds[1][axis]);
            }
            let part = record
                .parts
                .get(index)
                .filter(|part| part.id == leaf.object)
                .or_else(|| record.parts.iter().find(|part| part.id == leaf.object));
            let nothing = PartRecord::default();
            let part = part.unwrap_or(&nothing);
            let own = part.metadata.get("extruder").and_then(|value| value.trim().parse::<u32>().ok()).filter(|value| *value > 0);
            let color = if leaves.len() == 1 { object_color } else { own.map_or(object_color, base) };
            let base_name = name(color);
            let resolve = |state: u32| if state == 0 { base_name.clone() } else { name(state) };
            let plain = |state: u32| state.to_string();
            let mut digest = |painted: &Painted, first: bool| {
                let triangles = painted.triangles.iter().copied();
                if first {
                    paint_digest(triangles, &painted.texts, &base_name, &resolve, &mut self.broken_paint)
                } else {
                    paint_digest(triangles, &painted.texts, "0", &plain, &mut self.broken_paint)
                }
            };
            let paint = [digest(&mesh.paint[0], true), digest(&mesh.paint[1], false), digest(&mesh.paint[2], false), digest(&mesh.paint[3], false)];
            let values = settings(&part.metadata, name);
            for (position, child) in part.children.iter().enumerate() {
                attachments.insert(format!("part {index} block {position}"), child.clone());
            }
            parts.push(PartView {
                name: part.metadata.get("name").cloned().unwrap_or_default(),
                kind: if part.kind.is_empty() { "normal_part".to_owned() } else { part.kind.clone() },
                vertices: mesh.vertices,
                triangles: mesh.triangles,
                geometry: mesh.digest.clone(),
                bounds,
                transform: leaf.transform,
                color: base_name,
                paint,
                values,
            });
        }
        if let Some(heights) = facts.layer_heights.get(&position) {
            attachments.insert("layer heights".to_owned(), heights.clone());
        }
        if let Some(ears) = facts.brim_ears.get(&position) {
            attachments.insert("brim ears".to_owned(), ears.clone());
        }
        if let Some(cut) = facts.cuts.get(&position) {
            attachments.insert("cut".to_owned(), cut.clone());
        }
        for (range, options) in facts.layer_ranges.get(&position).into_iter().flatten() {
            for (key, value) in options {
                attachments.insert(format!("layer range {range} {key}"), resolve_setting(key, value, name));
            }
        }
        let piece = PieceView {
            name: record.metadata.get("name").cloned().unwrap_or_else(|| shape_name.to_owned()),
            transform: IDENTITY,
            printable: true,
            values: settings(&record.metadata, name),
            attachments,
            parts,
        };
        if parts_missing(low, high) {
            (low, high) = ([0.0; 3], [0.0; 3]);
        }
        (piece, [low, high])
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Aspects {
    pub values: bool,
    pub attachments: bool,
    pub colors: bool,
    pub unplaced_colors: bool,
    pub recentered: bool,
}

fn number_text(text: &str) -> String {
    text.split(',').map(|value| value.trim().parse::<f64>().map_or_else(|_| value.to_owned(), |number| number.to_string())).collect::<Vec<_>>().join(",")
}

pub fn same_value(first: &str, second: &str) -> bool {
    first == second || number_text(first) == number_text(second)
}

pub fn is_private(key: &str) -> bool {
    ["bbl_use_printhost", "bed_custom_model", "bed_custom_texture", "host_type", "post_process", "print_host"].contains(&key) || key.starts_with("printhost_") || key.starts_with("print_host_")
}

pub fn belongs_to_plate(key: &str) -> bool {
    const FILE_LEVEL: [&str; 18] = [
        "from", "name", "version", "curr_bed_type", "different_settings_to_system", "inherits_group", "wipe_tower_x", "wipe_tower_y", "flush_volumes_matrix",
        "flush_volumes_vector", "flush_multiplier", "flush_into_infill", "flush_into_objects", "flush_into_support", "is_custom_defined", "url", "print_settings_id", "printer_settings_id",
    ];
    const PROFILE_FACTS: [&str; 10] = [
        "print_compatible_printers", "upward_compatible_machine", "compatible_printers_condition", "compatible_processes_condition", "printer_timestamp", "print_timestamp", "include",
        "different_settings", "inherits", "printer_flush_multiplier",
    ];
    !FILE_LEVEL.contains(&key) && !PROFILE_FACTS.contains(&key) && !key.contains("layer_print_sequence") && !key.contains("layers_print_sequence") && !key.starts_with("filament_") && !key.starts_with("future_")
}

pub type Differences = BTreeMap<String, usize>;

fn note(differences: &mut Differences, kind: impl Into<String>) {
    *differences.entry(kind.into()).or_default() += 1;
}

pub fn close(first: &Matrix, second: &Matrix) -> bool {
    first.iter().zip(second).enumerate().all(|(index, (first, second))| (first - second).abs() <= if index < 9 { 1e-5 } else { 2e-3 })
}

fn prints(kind: &str) -> bool {
    kind == "normal_part" || kind == "modifier_part"
}

fn part_differences(first: &PartView, second: &PartView, aspects: Aspects) -> Vec<String> {
    let mut found = Vec::new();
    let mut check = |same: bool, kind: &str| {
        if !same {
            found.push(kind.to_owned());
        }
    };
    check(first.vertices == second.vertices && first.triangles == second.triangles, "mesh counts");
    let same_place = first.bounds.iter().flatten().zip(second.bounds.iter().flatten()).all(|(first, second)| (first - second).abs() < 2e-3);
    let recentered = aspects.recentered && same_place;
    check(recentered || first.geometry == second.geometry, "geometry");
    check(first.kind == second.kind, "part kind");
    check(first.name.is_empty() || first.name == second.name, "part name");
    check(recentered || close(&first.transform, &second.transform), "part transform");
    let comparable = aspects.colors && prints(&first.kind) && !first.color.starts_with("filament ") && !second.color.starts_with("filament ");
    check(!comparable || first.color == second.color, "part color");
    for (channel, kind) in ["color paint", "support paint", "seam paint", "fuzzy paint"].into_iter().enumerate() {
        check(channel == 0 && !(comparable && first.kind == "normal_part") || first.paint[channel] == second.paint[channel], kind);
    }
    if aspects.values {
        found.extend(value_differences("part setting", &first.values, &second.values));
    }
    found
}

pub fn value_differences(kind: &str, first: &Values, second: &Values) -> Vec<String> {
    let mut found = Vec::new();
    for (key, value) in first {
        match second.get(key) {
            None => found.push(format!("{kind} lost: {key}")),
            Some(other) if other != value && !(other == "missing" && key.starts_with("support_")) => found.push(format!("{kind} changed: {key}")),
            Some(_) => {}
        }
    }
    found.extend(second.keys().filter(|key| !first.contains_key(*key)).map(|key| format!("{kind} added: {key}")));
    found
}

fn piece_differences(first: &PieceView, second: &PieceView, aspects: Aspects) -> Vec<String> {
    let mut found = Vec::new();
    if !first.name.is_empty() && first.name != second.name {
        found.push("piece name".to_owned());
    }
    if !close(&first.transform, &second.transform) {
        found.push("piece position".to_owned());
    }
    if first.printable != second.printable {
        found.push("piece printable".to_owned());
    }
    if first.parts.len() != second.parts.len() {
        found.push("part count".to_owned());
    }
    for (first, second) in first.parts.iter().zip(&second.parts) {
        found.extend(part_differences(first, second, aspects));
    }
    if aspects.values {
        found.extend(value_differences("object setting", &first.values, &second.values));
    }
    if aspects.attachments {
        found.extend(value_differences("attachment", &first.attachments, &second.attachments));
    }
    found
}

pub fn compare_pieces(first: &[PieceView], second: &[PieceView], aspects: Aspects, differences: &mut Differences) {
    if first.len() != second.len() {
        note(differences, if first.len() > second.len() { "pieces missing" } else { "pieces added" });
    }
    let mut left: Vec<&PieceView> = second.iter().collect();
    let mut unmatched = Vec::new();
    for piece in first {
        match left.iter().position(|other| piece_differences(piece, other, aspects).is_empty()) {
            Some(position) => {
                left.swap_remove(position);
            }
            None => unmatched.push(piece),
        }
    }
    for piece in unmatched {
        let best = left
            .iter()
            .enumerate()
            .map(|(position, other)| (piece_differences(piece, other, aspects), position))
            .min_by_key(|(found, _)| found.len());
        if let Some((found, position)) = best {
            left.swap_remove(position);
            for kind in found {
                note(differences, kind);
            }
        }
    }
}

pub fn compare_plate(first: &PlateView, second: &PlateView, aspects: Aspects, differences: &mut Differences) {
    if first.label != second.label {
        note(differences, "plate label");
    }
    if first.plate_type != second.plate_type {
        note(differences, "plate type");
    }
    if aspects.attachments && first.changes != second.changes {
        note(differences, "layer changes");
    }
    compare_pieces(&first.pieces, &second.pieces, aspects, differences);
}

pub fn compare(first: &View, second: &View, aspects: Aspects) -> Differences {
    let mut differences = Differences::new();
    if first.plates.len() != second.plates.len() {
        note(&mut differences, format!("plate count {}", if first.plates.len() > second.plates.len() { "smaller" } else { "larger" }));
    }
    for (first, second) in first.plates.iter().zip(&second.plates) {
        compare_plate(first, second, aspects, &mut differences);
    }
    let mut unplaced = Differences::new();
    compare_pieces(&first.unplaced, &second.unplaced, Aspects { colors: aspects.unplaced_colors, ..aspects }, &mut unplaced);
    unplaced.remove("piece position");
    differences.extend(unplaced.into_iter().map(|(kind, count)| (format!("unplaced: {kind}"), count)));
    differences
}
