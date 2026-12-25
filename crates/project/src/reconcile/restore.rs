use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use slicer_model::exchange::{FileFilament, ObjectEvidence};
use slicer_model::{ColorId, Object, ObjectId, Part, PartId, PartKind, PartPaint, SettingValue, Settings};

use super::filaments::Filaments;
use super::links::{Links, same_reference};
use super::plates::Matching;
use super::{Context, FreshNames};
use crate::colors::{Coloring, decode, referenced, referenced_colors};
use crate::notice::{Notice, UnlinkReason};
use slicer_model::private::{is_private_setting, public_text};
use crate::schema::{SavedObject, SavedPart, SavedWrittenObject};
use crate::values::{common_name, is_filament_reference, lookup, same_value};

const POSITION_TOLERANCE: f64 = 1e-3;

pub struct Piece {
    pub object: ObjectId,
    pub colors: BTreeMap<ColorId, FileFilament>,
    pub unchanged_colors: bool,
    pub written: Option<usize>,
}

pub struct OverrideNotice {
    pub object: ObjectId,
    pub part: Option<PartId>,
    pub loaded: ObjectId,
    pub change: Change,
}

pub enum Change {
    Changed { setting: String, written: Option<SettingValue>, found: SettingValue },
    Removed { setting: String, written: SettingValue },
}

#[derive(Default)]
pub struct Restored {
    pub objects: BTreeMap<ObjectId, Object>,
    pub pieces: BTreeMap<ObjectId, Piece>,
    pub overrides: Vec<OverrideNotice>,
    pub notices: Vec<Notice>,
}

struct Copy<'a> {
    loaded: &'a Object,
    evidence: &'a ObjectEvidence,
    written: usize,
    places: Vec<Option<usize>>,
    coloring: Option<Coloring>,
}

struct Draft<'a> {
    copy: Copy<'a>,
    object: Object,
    colors: BTreeMap<ColorId, FileFilament>,
    explained: bool,
    unchanged_colors: bool,
    changes: Vec<(Option<usize>, Change)>,
}

pub fn restore_objects(context: &Context, filaments: &Filaments, links: &Links, matching: &Matching) -> Restored {
    let mut restored = Restored::default();
    let mut objects = FreshNames::reserving(context.saved.objects.iter().map(|object| &object.id.0));
    let mut parts =
        FreshNames::reserving(context.saved.objects.iter().flat_map(|object| &object.parts).map(|part| &part.id.0));
    let mut copies: BTreeMap<&ObjectId, Vec<Copy>> = BTreeMap::new();
    let saved_objects: BTreeMap<&ObjectId, &SavedObject> =
        context.saved.objects.iter().map(|object| (&object.id, object)).collect();
    for (id, loaded) in &context.loaded.objects {
        let link = links.by_object.get(id).and_then(|link| {
            let master = &context.saved.written.objects[link.written].object;
            Some((link.written, *saved_objects.get(master)?, *context.found.get(id)?))
        });
        match link {
            Some((written, saved, evidence)) => {
                let places = align(&saved.parts, loaded);
                let coloring = saved_order(loaded, &places, saved);
                copies.entry(&saved.id).or_default().push(Copy { loaded, evidence, written, places, coloring });
            }
            None => add_new(&mut restored, loaded, context.found.get(id).copied(), &mut objects, &mut parts),
        }
    }
    for saved in &context.saved.objects {
        match copies.remove(&saved.id) {
            Some(copies) => {
                let drafts = draft_all(context, filaments, matching, saved, copies);
                settle(&mut restored, context, saved, drafts, &mut objects, &mut parts);
            }
            None => restored
                .notices
                .push(Notice::ObjectRemoved { object: saved.id.clone(), name: saved.name.clone() }),
        }
    }
    for (id, candidates) in &links.ambiguous {
        if let Some(piece) = restored.pieces.get(id) {
            let candidates = candidates.iter().cloned().collect();
            restored.notices.push(Notice::ObjectAmbiguous { object: piece.object.clone(), candidates });
        }
    }
    restored
}

fn add_new(
    restored: &mut Restored,
    loaded: &Object,
    evidence: Option<&ObjectEvidence>,
    objects: &mut FreshNames,
    parts: &mut FreshNames,
) {
    let mut object = loaded.clone();
    object.id = ObjectId(objects.fresh(&loaded.id.0));
    for part in &mut object.parts {
        part.id = PartId(parts.fresh(&part.id.0));
    }
    let colors = evidence.map(|evidence| evidence.colors.clone()).unwrap_or_default();
    let piece = Piece { object: object.id.clone(), colors, unchanged_colors: false, written: None };
    restored.pieces.insert(loaded.id.clone(), piece);
    restored.objects.insert(object.id.clone(), object);
}

fn align(saved: &[SavedPart], loaded: &Object) -> Vec<Option<usize>> {
    let same_name = |saved: &SavedPart, part: &Part| saved.name == public_text(&part.name);
    let same_size = |saved: &SavedPart, part: &Part| saved.triangles == part.mesh.triangles.len();
    let straight = saved.len() == loaded.parts.len()
        && saved.iter().zip(&loaded.parts).all(|(saved, part)| same_name(saved, part) || same_size(saved, part));
    if straight {
        return (0..saved.len()).map(Some).collect();
    }
    let mut used = BTreeSet::new();
    let mut find = |part: &Part| {
        let place = (0..saved.len())
            .find(|place| !used.contains(place) && same_name(&saved[*place], part) && same_size(&saved[*place], part))?;
        used.insert(place);
        Some(place)
    };
    loaded.parts.iter().map(&mut find).collect()
}

fn saved_order(loaded: &Object, places: &[Option<usize>], saved: &SavedObject) -> Option<Coloring> {
    if places.len() != saved.parts.len() {
        return None;
    }
    let mut order: Vec<(usize, &Part)> =
        places.iter().zip(&loaded.parts).map(|(place, part)| Some(((*place)?, part))).collect::<Option<_>>()?;
    order.sort_by_key(|(place, _)| *place);
    let same_sizes = order.iter().all(|(place, part)| saved.parts[*place].triangles == part.mesh.triangles.len());
    same_sizes.then(|| Coloring {
        color: loaded.color,
        parts: order.iter().map(|(_, part)| (part.color, part.paint.color.clone())).collect(),
    })
}

fn master_coloring(context: &Context, filaments: &Filaments, saved: &SavedObject, copies: &[Copy]) -> Option<(Coloring, bool)> {
    let structure = |paints: Vec<slicer_model::Paint>| Coloring {
        color: saved.color,
        parts: saved.parts.iter().map(|part| part.color).zip(paints).collect(),
    };
    let genuine = |coloring: &Coloring| coloring.hash() == saved.colors_hash;
    if copies.iter().any(|copy| copy.coloring.is_some()) {
        let paints = saved.parts.iter().map(|part| decode(part.paint.as_deref()?, part.triangles));
        let stored = paints.collect::<Option<Vec<_>>>().filter(|_| !saved.parts.is_empty()).map(structure);
        if let Some(stored) = stored.filter(genuine) {
            return Some((stored, true));
        }
    }
    copies.iter().find_map(|copy| {
        let found = copy.coloring.as_ref()?;
        let written = &context.saved.written.objects[copy.written];
        let masters = inverse(&written.colors);
        let map = copy.evidence.colors.iter().filter_map(|(color, filament)| {
            Some((*color, *masters.get(&filaments.to_saved(*filament)?)?))
        });
        let candidate = found.renumber(&map.collect())?;
        let candidate = structure(candidate.parts.into_iter().map(|(_, paint)| paint).collect());
        genuine(&candidate).then_some((candidate, false))
    })
}

fn inverse(colors: &BTreeMap<ColorId, FileFilament>) -> BTreeMap<FileFilament, ColorId> {
    let mut masters = BTreeMap::new();
    for (color, filament) in colors {
        masters.entry(*filament).or_insert(*color);
    }
    masters
}

fn draft_all<'a>(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    saved: &SavedObject,
    copies: Vec<Copy<'a>>,
) -> (Vec<Draft<'a>>, Option<Coloring>) {
    let master = master_coloring(context, filaments, saved, &copies);
    let drafts = copies
        .into_iter()
        .map(|copy| draft(context, filaments, matching, saved, master.as_ref().map(|(master, _)| master), copy))
        .collect();
    (drafts, master.filter(|(_, stored)| *stored).map(|(master, _)| master))
}

fn draft<'a>(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    saved: &SavedObject,
    master: Option<&Coloring>,
    copy: Copy<'a>,
) -> Draft<'a> {
    let written = &context.saved.written.objects[copy.written];
    let mut prints = vec![true; saved.parts.len()];
    for (place, part) in copy.places.iter().zip(&copy.loaded.parts) {
        if let Some(place) = place {
            prints[*place] = matches!(part.kind, PartKind::Normal | PartKind::Modifier | PartKind::Unknown(_));
        }
    }
    let explained = master
        .zip(copy.coloring.as_ref())
        .and_then(|(master, found)| Some((master, master.explain(found, &prints)?)));
    let mut colors: BTreeMap<ColorId, FileFilament> = match &explained {
        Some((_, map)) => {
            map.iter().filter_map(|(master, found)| Some((*master, *copy.evidence.colors.get(found)?))).collect()
        }
        None => copy.evidence.colors.clone(),
    };
    let is_idle = |color: &ColorId| explained.is_some() && !written.colors.contains_key(color);
    let idle: Vec<ColorId> = colors.keys().copied().filter(is_idle).collect();
    let mut object = copy.loaded.clone();
    if let Some((_, map)) = &explained {
        object.reserved_colors = reserved_colors(filaments, saved, written, &copy, map, &mut colors);
    }
    let unchanged_colors = explained.is_some()
        && colors.iter().all(|(color, filament)| {
            written.colors.get(color).is_none_or(|written| filaments.to_saved(*filament) == Some(*written))
        });
    if let Some((master, _)) = &explained {
        object.color = master.color;
        for (part, place) in object.parts.iter_mut().zip(&copy.places) {
            if let Some((color, paint)) = place.and_then(|place| master.parts.get(place)) {
                part.color = *color;
                if part.paint.color != *paint {
                    part.paint = Arc::new(PartPaint { color: paint.clone(), ..(*part.paint).clone() });
                }
            }
        }
    }
    for (part, place) in object.parts.iter_mut().zip(&copy.places) {
        restore_finished(part, place.map(|place| &saved.parts[place]));
    }
    let process = same_plate_process(context, matching, &copy.loaded.id);
    let mut rules = Rules {
        filaments,
        evidence_colors: &copy.evidence.colors,
        colors: &mut colors,
        explained: explained.is_some(),
        taken: written.colors.keys().copied().collect(),
    };
    let mut changes = Vec::new();
    let effective = |setting: &str| lookup(&saved.overrides, setting).or_else(|| lookup_process(context, process?, setting));
    let merged = rules.merge(&saved.overrides, &written.settings, &copy.evidence.settings, &copy.loaded.overrides, &effective);
    object.overrides = merged.0;
    changes.extend(merged.1.into_iter().map(|change| (None, change)));
    let nothing = Settings::new();
    for (index, place) in copy.places.iter().enumerate() {
        let Some(place) = *place else {
            continue;
        };
        let part = &saved.parts[place];
        let effective = |setting: &str| lookup(&part.overrides, setting).or_else(|| lookup(&object.overrides, setting)).or_else(|| lookup_process(context, process?, setting));
        let (overrides, part_changes) = rules.merge(
            &part.overrides,
            written.parts.get(place).unwrap_or(&nothing),
            copy.evidence.parts.get(index).unwrap_or(&copy.loaded.parts[index].overrides),
            &copy.loaded.parts[index].overrides,
            &effective,
        );
        object.parts[index].overrides = overrides;
        changes.extend(part_changes.into_iter().map(|change| (Some(index), change)));
    }
    let needed: BTreeSet<ColorId> = std::iter::once(&object.overrides)
        .chain(object.parts.iter().map(|part| &part.overrides))
        .flat_map(referenced_colors)
        .chain(object.reserved_colors.iter().copied())
        .collect();
    colors.retain(|color, _| needed.contains(color) || !idle.contains(color));
    let explained = explained.is_some();
    Draft { copy, object, colors, explained, unchanged_colors, changes }
}

fn reserved_colors(
    filaments: &Filaments,
    saved: &SavedObject,
    written: &SavedWrittenObject,
    copy: &Copy,
    map: &BTreeMap<ColorId, ColorId>,
    colors: &mut BTreeMap<ColorId, FileFilament>,
) -> BTreeSet<ColorId> {
    let mut reserved = BTreeSet::new();
    for found in &copy.loaded.reserved_colors {
        let Some(filament) = copy.evidence.colors.get(found).copied() else {
            continue;
        };
        let original = filaments.to_saved(filament);
        let painted = map.iter().filter(|(_, other)| *other == found).map(|(master, _)| *master);
        let unpainted = written.colors.iter().filter(|(master, other)| !map.contains_key(master) && Some(**other) == original);
        let candidates: BTreeSet<ColorId> = painted.chain(unpainted.map(|(master, _)| *master)).collect();
        let mut chosen: BTreeSet<ColorId> = candidates.intersection(&saved.reserved_colors).copied().collect();
        if chosen.is_empty() {
            let is_free = |color: &ColorId| !written.colors.contains_key(color) && !colors.contains_key(color);
            chosen.extend(candidates.first().copied().or_else(|| (1..=u8::MAX).map(ColorId).find(is_free)));
        }
        colors.extend(chosen.iter().map(|color| (*color, filament)));
        reserved.extend(chosen);
    }
    reserved
}

fn same_plate_process(context: &Context, matching: &Matching, object: &ObjectId) -> Option<usize> {
    let mut sources = BTreeSet::new();
    for (index, plate) in context.loaded.plates.iter().enumerate() {
        if plate.placements.iter().any(|placement| placement.object == *object) {
            sources.insert(matching.plates[index].source());
        }
    }
    let mut sources = sources.into_iter();
    sources.next().filter(|_| sources.next().is_none()).flatten()
}

fn lookup_process<'a>(context: &'a Context, plate: usize, setting: &str) -> Option<&'a SettingValue> {
    let process = &context.saved.plates[plate].settings.process;
    lookup(&process.changes, setting).or_else(|| lookup(&context.saved.profiles.get(&process.profile)?.values, setting))
}

struct Rules<'a> {
    filaments: &'a Filaments,
    evidence_colors: &'a BTreeMap<ColorId, FileFilament>,
    colors: &'a mut BTreeMap<ColorId, FileFilament>,
    explained: bool,
    taken: BTreeSet<ColorId>,
}

impl Rules<'_> {
    fn merge<'b>(
        &mut self,
        saved: &Settings,
        written: &Settings,
        found: &Settings,
        loaded: &Settings,
        effective: &dyn Fn(&str) -> Option<&'b SettingValue>,
    ) -> (Settings, Vec<Change>) {
        let mut merged = Settings::new();
        let mut changes = Vec::new();
        let (mut kept, mut replaced) = (BTreeSet::new(), BTreeSet::new());
        for (setting, value) in found {
            let reference = is_filament_reference(setting);
            let original = lookup(written, setting);
            if original.is_some_and(|original| self.same(setting, original, value, !written.contains_key(setting))) {
                kept.insert(common_name(setting));
                if reference && !self.explained && lookup(saved, setting).is_some() {
                    merged.insert(setting.clone(), loaded.get(setting).unwrap_or(value).clone());
                }
                continue;
            }
            let harmless = |current: &SettingValue| !reference && same_value(setting, current, value);
            if original.is_none() && effective(setting).is_some_and(harmless) {
                continue;
            }
            replaced.insert(common_name(setting));
            let model_value = loaded.get(setting).unwrap_or(value);
            let model_value = if reference { self.master_reference(model_value) } else { model_value.clone() };
            merged.insert(setting.clone(), model_value);
            if original.is_none() && is_private_setting(setting, value) {
                continue;
            }
            changes.push(Change::Changed { setting: setting.clone(), written: original.cloned(), found: value.clone() });
        }
        for (setting, value) in saved {
            let common = common_name(setting);
            let restored = merged.keys().any(|merged| common_name(merged) == common);
            if !merged.contains_key(setting) && !restored && (kept.contains(common) || !replaced.contains(common)) {
                merged.insert(setting.clone(), value.clone());
            }
        }
        for (setting, value) in written {
            if lookup(found, setting).is_none() {
                changes.push(Change::Removed { setting: setting.clone(), written: value.clone() });
            }
        }
        (merged, changes)
    }

    fn same(&self, setting: &str, written: &SettingValue, found: &SettingValue, renamed: bool) -> bool {
        if !is_filament_reference(setting) {
            return same_value(setting, written, found);
        }
        same_reference(written, found, self.filaments)
            || renamed && referenced(written) == Some(1) && referenced(found).is_none()
    }

    fn master_reference(&mut self, value: &SettingValue) -> SettingValue {
        let Some(found) = referenced(value).map(ColorId).filter(|_| self.explained) else {
            return value.clone();
        };
        let Some(filament) = self.evidence_colors.get(&found).copied() else {
            return value.clone();
        };
        let known = self.colors.iter().find(|(_, other)| **other == filament).map(|(color, _)| *color);
        let color = known.or_else(|| {
            let free = (1..=u8::MAX).map(ColorId);
            free.into_iter().find(|color| !self.taken.contains(color) && !self.colors.contains_key(color))
        });
        match color {
            Some(color) => {
                self.colors.insert(color, filament);
                SettingValue::One(color.0.to_string())
            }
            None => value.clone(),
        }
    }
}

fn settle(
    restored: &mut Restored,
    context: &Context,
    saved: &SavedObject,
    (drafts, stored_master): (Vec<Draft>, Option<Coloring>),
    objects: &mut FreshNames,
    parts: &mut FreshNames,
) {
    let mut groups: Vec<Vec<Draft>> = Vec::new();
    for draft in drafts {
        match groups.iter_mut().find(|group| difference(&group[0], &draft).is_none()) {
            Some(group) => group.push(draft),
            None => groups.push(vec![draft]),
        }
    }
    let changed = |draft: &Draft| draft.changes.iter().any(|(_, change)| matches!(change, Change::Changed { .. }));
    groups.sort_by_key(|group| (!group[0].explained, changed(&group[0]), std::cmp::Reverse(group.len())));
    let kept_master = stored_master.filter(|_| !groups[0][0].explained).and_then(|master| kept_master(saved, &groups[0][0], master));
    let mut reasons = Vec::new();
    for group in &groups[1..] {
        reasons.push(difference(&groups[0][0], &group[0]));
    }
    let owner_kept = kept_master.is_none();
    let mut reasons = std::iter::once((!owner_kept).then_some(UnlinkReason::Repainted)).chain(reasons);
    let textures: Textures = saved
        .parts
        .iter()
        .map(|part| crate::texture::restore(part.picture_source.as_ref()?, &context.saved.pictures, part.triangles))
        .collect();
    if let Some(mut master) = kept_master {
        restore_textures(&mut master, &groups[0][0].copy.places, saved, &textures);
        restored.objects.insert(master.id.clone(), master);
    }
    for (index, group) in groups.into_iter().enumerate() {
        let reason = reasons.next().flatten();
        let owner = index == 0 && owner_kept;
        let first = &group[0];
        let mut object = first.object.clone();
        restore_textures(&mut object, &first.copy.places, saved, &textures);
        object.id = if owner { saved.id.clone() } else { ObjectId(objects.fresh(&first.copy.loaded.id.0)) };
        let renamed = group.iter().map(|draft| &draft.copy.loaded.name).find(|name| public_text(name) != saved.name);
        if let Some(name) = renamed {
            object.name.clone_from(name);
        }
        if first.explained {
            object.reserved_colors = group.iter().flat_map(|draft| &draft.object.reserved_colors).copied().collect();
        }
        for (part, place) in object.parts.iter_mut().zip(&first.copy.places) {
            part.id = match place.filter(|_| owner) {
                Some(place) => saved.parts[place].id.clone(),
                None => PartId(parts.fresh(&part.id.0)),
            };
        }
        if let Some(reason) = reason {
            let master = saved.id.clone();
            restored.notices.push(Notice::ObjectUnlinked { object: object.id.clone(), master, reason });
        }
        for draft in group {
            let piece = Piece {
                object: object.id.clone(),
                colors: draft.colors,
                unchanged_colors: draft.unchanged_colors,
                written: Some(draft.copy.written),
            };
            restored.pieces.insert(draft.copy.loaded.id.clone(), piece);
            restored.overrides.extend(draft.changes.into_iter().map(|(part, change)| OverrideNotice {
                object: object.id.clone(),
                part: part.map(|part| object.parts[part].id.clone()),
                loaded: draft.copy.loaded.id.clone(),
                change,
            }));
        }
        restored.objects.insert(object.id.clone(), object);
    }
}

fn kept_master(saved: &SavedObject, draft: &Draft, master: Coloring) -> Option<Object> {
    draft.copy.coloring.as_ref()?;
    let mut object = draft.copy.loaded.clone();
    object.id = saved.id.clone();
    object.color = saved.color;
    object.overrides = saved.overrides.clone();
    object.reserved_colors = saved.reserved_colors.clone();
    for (part, place) in object.parts.iter_mut().zip(&draft.copy.places) {
        let place = (*place)?;
        let (color, paint) = master.parts.get(place)?;
        part.id = saved.parts[place].id.clone();
        part.color = *color;
        part.overrides = saved.parts[place].overrides.clone();
        part.paint = Arc::new(PartPaint { color: paint.clone(), ..(*part.paint).clone() });
        restore_finished(part, Some(&saved.parts[place]));
    }
    Some(object)
}

fn restore_finished(part: &mut Part, saved: Option<&SavedPart>) {
    let Some(encoded) = saved.filter(|saved| saved.triangles == part.mesh.triangles.len()).and_then(|saved| saved.finished.as_deref()) else { return };
    if let Some(finished) = decode(encoded, part.mesh.triangles.len()) {
        part.paint = Arc::new(PartPaint { finished, ..(*part.paint).clone() });
    }
}

type Textures = Vec<Option<Arc<slicer_model::Texture>>>;

fn restore_textures(object: &mut Object, places: &[Option<usize>], saved: &SavedObject, textures: &Textures) {
    for (part, place) in object.parts.iter_mut().zip(places) {
        let texture = place.filter(|place| saved.parts[*place].triangles == part.mesh.triangles.len()).and_then(|place| textures[place].clone());
        if let Some(texture) = texture {
            part.paint = Arc::new(PartPaint { texture: Some(texture), ..(*part.paint).clone() });
        }
    }
}

fn difference(first: &Draft, second: &Draft) -> Option<UnlinkReason> {
    let (left, right) = (&first.object, &second.object);
    let near = |left: f64, right: f64| (left - right).abs() <= POSITION_TOLERANCE;
    let same_shape = left.parts.len() == right.parts.len()
        && left.parts.iter().zip(&right.parts).all(|(left, right)| {
            left.kind == right.kind
                && left.transform.0.iter().zip(&right.transform.0).all(|(left, right)| near(*left, *right))
                && (Arc::ptr_eq(&left.mesh, &right.mesh)
                    || left.mesh.triangles == right.mesh.triangles
                        && left.mesh.vertices.len() == right.mesh.vertices.len()
                        && left.mesh.vertices.iter().flatten().zip(right.mesh.vertices.iter().flatten()).all(
                            |(left, right)| near(f64::from(*left), f64::from(*right)),
                        ))
        });
    if !same_shape {
        return Some(UnlinkReason::Reshaped);
    }
    let same_paint = first.explained == second.explained
        && (first.explained || first.colors == second.colors)
        && Coloring::of(left) == Coloring::of(right)
        && left.parts.iter().zip(&right.parts).all(|(left, right)| {
            Arc::ptr_eq(&left.paint, &right.paint)
                || left.paint.support == right.paint.support
                    && left.paint.seam == right.paint.seam
                    && left.paint.fuzzy == right.paint.fuzzy
        });
    if !same_paint {
        return Some(UnlinkReason::Repainted);
    }
    let same_settings = left.overrides == right.overrides
        && left.parts.iter().zip(&right.parts).all(|(left, right)| left.overrides == right.overrides);
    (!same_settings).then_some(UnlinkReason::SettingsChanged)
}
