use std::collections::BTreeSet;

use slicer_editor::{Command, MissingPlacements, effective};
use slicer_layout::{RoomProblem, make_room};
use slicer_model::{
    ColorId, Document, Machine, Object, ObjectId, PaletteSlot, PartKind, Placement, PlacementId, PlateId, ProfileUse, Profile, ProfileId, SettingValue, SlotIndex, Transform,
};
use slicer_package::paint;
use std::collections::BTreeMap;

pub fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

pub fn value<'a>(profiles: &'a BTreeMap<ProfileId, Profile>, used: &'a ProfileUse, key: &str) -> Option<&'a SettingValue> {
    effective(profiles, used, key)
}

const FILAMENT_SETTINGS: [&str; 6] =
    ["wall_filament", "sparse_infill_filament", "solid_infill_filament", "support_filament", "support_interface_filament", "extruder"];

pub fn printing(object: &Object) -> BTreeSet<ColorId> {
    let mut colors = BTreeSet::new();
    let mut named = |set: &slicer_model::Settings| {
        let numbers = FILAMENT_SETTINGS.iter().filter_map(|key| first(set.get(*key)?).trim().parse::<u8>().ok());
        colors.extend(numbers.filter(|number| *number > 0).map(ColorId));
    };
    named(&object.overrides);
    object.parts.iter().filter(|part| matches!(part.kind, PartKind::Normal | PartKind::Modifier)).for_each(|part| named(&part.overrides));
    for part in &object.parts {
        match part.kind {
            PartKind::Normal => {
                colors.insert(part.color.unwrap_or(object.color));
                let states = part.paint.color.used_texts().filter_map(|text| paint::states(text).ok()).flatten();
                colors.extend(states.filter(|state| *state > 0).map(ColorId));
            }
            PartKind::Modifier => colors.extend(part.color),
            _ => {}
        }
    }
    colors
}

pub fn material(profiles: &BTreeMap<ProfileId, Profile>, used: &ProfileUse) -> Option<String> {
    value(profiles, used, "filament_type").map(|kind| first(kind).trim().to_owned())
}

pub fn own_filament(palette: &[PaletteSlot], colors: &BTreeMap<ColorId, SlotIndex>, base: ColorId) -> Option<ProfileUse> {
    let slot = colors.get(&base).or_else(|| colors.values().next()).map_or(0, |slot| usize::from(slot.0));
    palette.get(slot).or(palette.first()).map(|slot| slot.filament.clone())
}

pub struct Wanted {
    pub object: Object,
    pub transform: Transform,
    pub colors: BTreeMap<ColorId, slicer_model::SlotIndex>,
    pub count: u32,
}

pub struct Placed {
    pub moves: Vec<Command>,
    pub transforms: Vec<Vec<Transform>>,
}

pub fn find_room(document: &Document, machines: &[Machine], plate: &PlateId, wanted: &[Wanted]) -> Result<Placed, RoomProblem> {
    let mut tried = document.clone();
    let mut missing = Vec::new();
    let mut names = Vec::new();
    for (index, wanted) in wanted.iter().enumerate() {
        let id = ObjectId(format!("wanted {index}"));
        let object = Object { id: id.clone(), ..wanted.object.clone() };
        tried.objects.insert(id.clone(), object);
        tried.unplaced.push(Placement {
            id: PlacementId(format!("wanted {index}")),
            object: id.clone(),
            transform: wanted.transform.clone(),
            printable: true,
            color_map: wanted.colors.clone(),
        });
        if wanted.count > 0 {
            missing.push(MissingPlacements { object: id.clone(), plate: Some(plate.clone()), placements: wanted.count });
        }
        names.push(id);
    }
    if missing.is_empty() {
        return Ok(Placed { moves: Vec::new(), transforms: vec![Vec::new(); wanted.len()] });
    }
    let (moves, positions) = make_room(&tried, machines, &missing, Some(plate), 0.0)?;
    let own = |id: &ObjectId| {
        let mine = positions.iter().filter(|position| position.object == id.clone().into());
        mine.flat_map(|position| position.transforms.clone()).collect::<Vec<_>>()
    };
    Ok(Placed { moves, transforms: names.iter().map(own).collect() })
}
