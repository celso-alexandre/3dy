use std::collections::HashMap;
use std::sync::Arc;

use slicer_model::{ColorId, Document, Mesh, Paint, PartKind, Placement, Plate, ProfileUse, SettingValue, Settings};

use crate::digest::Running;
use crate::view::{PartView, PieceView, PlateView, Values, View, bounds, paint_digest, resolve_setting};

pub fn value_text(value: &SettingValue) -> String {
    match value {
        SettingValue::One(value) => value.clone(),
        SettingValue::Many(values) => values.join(","),
    }
}

pub fn effective(document: &Document, using: &ProfileUse) -> Values {
    let frozen = document.profiles.get(&using.profile).map(|profile| &profile.values);
    let mut values: Values = frozen.into_iter().flatten().map(|(key, value)| (key.clone(), value_text(value))).collect();
    values.extend(using.changes.iter().map(|(key, value)| (key.clone(), value_text(value))));
    values
}

fn color(document: &Document, plate: Option<&Plate>, slot: usize) -> String {
    let Some(slot) = plate.map_or(document.shelf.as_slice(), |plate| &plate.settings.palette).get(slot) else { return format!("missing slot {slot}") };
    let color = slot.color;
    let kind = effective(document, &slot.filament).remove("filament_type").unwrap_or_default();
    format!("{:02X}{:02X}{:02X}{:02X}/{kind}", color.red, color.green, color.blue, color.alpha)
}

fn kind_text(kind: &PartKind) -> String {
    match kind {
        PartKind::Normal => "normal_part",
        PartKind::Negative => "negative_part",
        PartKind::Modifier => "modifier_part",
        PartKind::SupportBlocker => "support_blocker",
        PartKind::SupportEnforcer => "support_enforcer",
        PartKind::Unknown(other) => other,
    }
    .to_owned()
}

pub fn mesh_digest(mesh: &Mesh) -> String {
    let mut running = Running::default();
    for value in mesh.vertices.iter().flatten() {
        running.add(&(value + 0.0).to_bits().to_le_bytes());
    }
    for corner in mesh.triangles.iter().flatten() {
        running.add(&corner.to_le_bytes());
    }
    running.finish()
}

#[derive(Default)]
pub struct Reader {
    meshes: HashMap<usize, (Arc<Mesh>, String)>,
    broken: usize,
}

impl Reader {
    pub fn view(&mut self, document: &Document) -> View {
        self.broken = 0;
        let mut view = View::default();
        for plate in &document.plates {
            view.plates.push(self.plate(document, plate));
        }
        view.unplaced = document.unplaced.iter().filter_map(|placement| self.piece(document, None, placement)).collect();
        view.broken_paint = self.broken;
        view
    }

    fn plate(&mut self, document: &Document, plate: &Plate) -> PlateView {
        let mut values = effective(document, &plate.settings.printer);
        let slot_name = |position: u32| color(document, Some(plate), position as usize - 1);
        values.extend(effective(document, &plate.settings.process).into_iter().map(|(key, value)| {
            let value = resolve_setting(&key, &value, &slot_name);
            (key, value)
        }));
        let mut palette = Vec::new();
        for (index, slot) in plate.settings.palette.iter().enumerate() {
            palette.push(format!("{} {} {:?}", color(document, Some(plate), index), slot.name, slot.feeder_place));
            values.extend(effective(document, &slot.filament).into_iter().map(|(key, value)| (format!("slot {index} {key}"), value)));
        }
        let purge = &plate.settings.purge;
        values.insert(
            "purge".to_owned(),
            format!("{} {:?} {} {} {}", purge.multiplier, purge.volumes, purge.into_infill, purge.into_objects, purge.into_support),
        );
        values.insert("machine".to_owned(), plate.machine.as_ref().map_or_else(String::new, |machine| machine.0.clone()));
        PlateView {
            label: plate.label.clone(),
            plate_type: plate.settings.plate_type.clone(),
            values,
            palette,
            changes: Vec::new(),
            pieces: plate.placements.iter().filter_map(|placement| self.piece(document, Some(plate), placement)).collect(),
        }
    }

    fn piece(&mut self, document: &Document, plate: Option<&Plate>, placement: &Placement) -> Option<PieceView> {
        let object = document.objects.get(&placement.object)?;
        let mut names: HashMap<u32, String> = HashMap::new();
        for (id, slot) in &placement.color_map {
            names.insert(u32::from(id.0), color(document, plate, usize::from(slot.0)));
        }
        let name = |id: u32| names.get(&id).cloned().unwrap_or_else(|| "missing".to_owned());
        let values = |settings: &Settings| -> Values { settings.iter().map(|(key, value)| (key.clone(), resolve_setting(key, &value_text(value), &name))).collect() };
        let mut parts = Vec::new();
        for part in &object.parts {
            let ColorId(base) = part.color.unwrap_or(object.color);
            let base = name(u32::from(base));
            let resolve = |state: u32| if state == 0 { base.clone() } else { name(state) };
            let plain = |state: u32| state.to_string();
            let paint = [
                digest(&part.paint.color, &base, &resolve, &mut self.broken),
                digest(&part.paint.support, "0", &plain, &mut self.broken),
                digest(&part.paint.seam, "0", &plain, &mut self.broken),
                digest(&part.paint.fuzzy, "0", &plain, &mut self.broken),
            ];
            let geometry = self.meshes.entry(Arc::as_ptr(&part.mesh) as usize).or_insert_with(|| (part.mesh.clone(), mesh_digest(&part.mesh))).1.clone();
            parts.push(PartView {
                name: part.name.clone(),
                kind: kind_text(&part.kind),
                vertices: part.mesh.vertices.len(),
                triangles: part.mesh.triangles.len(),
                geometry,
                bounds: bounds(part.mesh.vertices.iter().fold([f32::INFINITY; 3], |low, point| [0, 1, 2].map(|axis| low[axis].min(point[axis]))), part.mesh.vertices.iter().fold([f32::NEG_INFINITY; 3], |high, point| [0, 1, 2].map(|axis| high[axis].max(point[axis]))), &part.transform.0),
                transform: part.transform.0,
                color: base,
                paint,
                values: values(&part.overrides),
            });
        }
        Some(PieceView {
            name: object.name.clone(),
            transform: placement.transform.0,
            printable: placement.printable,
            values: values(&object.overrides),
            attachments: Values::new(),
            parts,
        })
    }
}

fn digest(paint: &Paint, base: &str, name: &impl Fn(u32) -> String, broken: &mut usize) -> String {
    let mut codes: HashMap<&str, u32> = HashMap::new();
    let mut texts: Vec<String> = Vec::new();
    let mut triangles = Vec::new();
    for (triangle, text) in paint.painted() {
        let code = *codes.entry(text).or_insert_with(|| {
            texts.push(text.to_owned());
            texts.len() as u32 - 1
        });
        triangles.push((triangle as u32, code));
    }
    paint_digest(triangles.into_iter(), &texts, base, name, broken)
}
