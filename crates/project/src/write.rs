use std::collections::BTreeSet;

use serde_json::Value;
use slicer_model::exchange::{Compatibility, PROJECT_FORMAT, WrittenObject};
use slicer_model::{Document, Object, Unit};

use crate::carried::{Carried, merge_project};
use crate::colors::{Coloring, encode, used_colors};
use crate::freeze::{adopt, digest};
use slicer_model::private::{public_settings, public_text};
use crate::texture::Kept;
use crate::schema::{
    MAJOR, MINOR, Project, SavedObject, SavedPart, SavedPlacement, SavedPlate, SavedSlot, Version, Written,
};

const SAVE_IDENTIFIER_LENGTH: usize = 32;

pub fn write(document: &Document, compatibility: &Compatibility, carried: &Carried) -> Vec<u8> {
    if let Some(newer) = &carried.newer {
        return newer.clone();
    }
    let document = adopt(document.clone());
    let kept = Kept::new(&document);
    let mut project = Project {
        format: PROJECT_FORMAT.to_owned(),
        version: Version { major: MAJOR, minor: MINOR },
        generator: format!("{} {}", slicer_model::exchange::APPLICATION_NAME, env!("CARGO_PKG_VERSION")),
        document_id: document.id,
        save_id: String::new(),
        objects: document.objects.values().map(|object| saved_object(object, compatibility, &kept)).collect(),
        profiles: document.profiles,
        plates: document.plates.iter().map(|plate| SavedPlate::new(plate, false)).collect(),
        unplaced: document.unplaced.iter().map(|placement| SavedPlacement::new(placement, false)).collect(),
        detached: document.detached.iter().map(|plate| SavedPlate::new(plate, true)).collect(),
        shelf: document.shelf.iter().map(SavedSlot::new).collect(),
        units: document.units.into_iter().map(|(id, unit)| Unit { id, ..unit }).collect(),
        pictures: kept.pictures,
        written: Written::new(compatibility),
    };
    let mut identifier = digest(&serde_json::to_vec(&project).unwrap_or_default());
    identifier.truncate(SAVE_IDENTIFIER_LENGTH);
    project.save_id = identifier;
    let Some(unknown) = &carried.unknown else {
        return serde_json::to_vec(&project).unwrap_or_default();
    };
    let mut value = serde_json::to_value(&project).unwrap_or(Value::Null);
    merge_project(&mut value, unknown);
    serde_json::to_vec(&value).unwrap_or_default()
}

fn saved_object(object: &Object, compatibility: &Compatibility, kept: &Kept) -> SavedObject {
    let needs_master = !colors_survive(object, compatibility);
    SavedObject {
        id: object.id.clone(),
        name: public_text(&object.name),
        color: object.color,
        colors_hash: Coloring::of(object).hash(),
        reserved_colors: object.reserved_colors.clone(),
        overrides: public_settings(&object.overrides),
        parts: object
            .parts
            .iter()
            .map(|part| SavedPart {
                id: part.id.clone(),
                name: public_text(&part.name),
                triangles: part.mesh.triangles.len(),
                color: part.color,
                overrides: public_settings(&part.overrides),
                paint: needs_master.then(|| encode(&part.paint.color)),
                finished: Some(encode(&part.paint.finished)).filter(|finished| !finished.is_empty()),
                picture_source: kept.saved(part),
            })
            .collect(),
    }
}

fn colors_survive(object: &Object, compatibility: &Compatibility) -> bool {
    let used = used_colors(object);
    let mut copies = compatibility.objects.iter().filter(|written| written.object == object.id).peekable();
    copies.peek().is_some() && copies.all(|written| keeps_every_color(written, &used))
}

fn keeps_every_color(written: &WrittenObject, used: &BTreeSet<slicer_model::ColorId>) -> bool {
    let distinct: BTreeSet<_> = written.colors.values().collect();
    distinct.len() == written.colors.len() && used.iter().all(|color| written.colors.contains_key(color))
}
