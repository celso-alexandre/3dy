use std::collections::{BTreeMap, BTreeSet, VecDeque};

use slicer_model::exchange::{FileFilament, FilamentRecord};
use slicer_model::{
    ColorId, Document, ObjectId, PaletteSlot, Placement, PlacementId, Plate, PlateId, PlateSettings, ProfileUse, Purge,
    SlotIndex,
};

use super::filaments::{Filaments, same_look};
use super::plates::Matching;
use super::restore::{Change, Piece, Restored};
use super::{Context, FreshNames, settings};
use crate::notice::{Notice, PlateDoubt};
use crate::schema::{SavedPlacement, SavedPlate};
use crate::values::preset_name;

struct Palette<'a> {
    context: &'a Context<'a>,
    filaments: &'a Filaments,
    slots: Vec<PaletteSlot>,
    by_filament: BTreeMap<FileFilament, usize>,
    by_loaded: BTreeMap<FileFilament, usize>,
    loaded: &'a PlateSettings,
    source: Option<usize>,
    recolored: BTreeSet<usize>,
    full: bool,
}

impl<'a> Palette<'a> {
    fn new(context: &'a Context, filaments: &'a Filaments, index: usize, source: Option<usize>) -> Self {
        let plate = &context.loaded.plates[index];
        let by_loaded = loaded_slots(context, plate);
        let (slots, by_filament) = match source {
            None => (plate.settings.palette.clone(), by_loaded.clone()),
            Some(source) => {
                let saved = &context.saved.plates[source];
                let slots: Vec<PaletteSlot> = saved.settings.palette.iter().map(|slot| slot.restore()).collect();
                let mut by_filament = BTreeMap::new();
                for (slot, filament) in written_palette(context, saved).iter().enumerate().take(slots.len()) {
                    if let Some(current) = filaments.to_current(*filament) {
                        by_filament.entry(current).or_insert(slot);
                    }
                }
                (slots, by_filament)
            }
        };
        let recolored = BTreeSet::new();
        Self { context, filaments, slots, by_filament, by_loaded, loaded: &plate.settings, source, recolored, full: false }
    }

    fn slot(&mut self, filament: FileFilament, home: Option<usize>) -> Option<SlotIndex> {
        if let Some(slot) = self.by_filament.get(&filament) {
            return u8::try_from(*slot).ok().map(SlotIndex);
        }
        let Ok(index) = u8::try_from(self.slots.len()) else {
            self.full = true;
            return None;
        };
        let mut slot = self.known_slot(filament, home).or_else(|| self.loaded_slot(filament))?;
        if let Some(record) = self.filaments.current.get(&filament) {
            slot.color = record.color;
        }
        slot.feeder_place = None;
        self.by_filament.insert(filament, self.slots.len());
        self.slots.push(slot);
        Some(SlotIndex(index))
    }

    fn new_piece(&mut self, loaded: &Placement) -> BTreeMap<ColorId, SlotIndex> {
        let context = self.context;
        let colors = context.found.get(&loaded.object).map(|evidence| &evidence.colors);
        let filament = |color: &ColorId, slot: &SlotIndex| {
            colors.and_then(|colors| colors.get(color)).copied().or_else(|| self.filaments_at([slot]).first().copied())
        };
        let wanted: Vec<(ColorId, FileFilament)> =
            loaded.color_map.iter().filter_map(|(color, slot)| Some((*color, filament(color, slot)?))).collect();
        wanted.into_iter().filter_map(|(color, filament)| Some((color, self.slot(filament, None)?))).collect()
    }

    fn reserved(&mut self, loaded: &Plate) -> BTreeSet<SlotIndex> {
        if self.source.is_none() {
            return loaded.reserved_slots.clone();
        }
        let source = self.source;
        self.filaments_at(&loaded.reserved_slots).into_iter().filter_map(|filament| self.slot(filament, source)).collect()
    }

    fn filaments_at<'b>(&self, slots: impl IntoIterator<Item = &'b SlotIndex>) -> BTreeSet<FileFilament> {
        let wanted: BTreeSet<usize> = slots.into_iter().map(|slot| usize::from(slot.0)).collect();
        self.by_loaded.iter().filter(|(_, slot)| wanted.contains(slot)).map(|(filament, _)| *filament).collect()
    }

    fn known_slot(&self, filament: FileFilament, home: Option<usize>) -> Option<PaletteSlot> {
        let saved = self.filaments.to_saved(filament)?;
        let plates = &self.context.saved.plates;
        home.and_then(|home| plates.get(home)).into_iter().chain(plates).find_map(|plate| {
            let place = written_palette(self.context, plate).iter().position(|written| *written == saved)?;
            Some(plate.settings.palette.get(place)?.restore())
        })
    }

    fn loaded_slot(&self, filament: FileFilament) -> Option<PaletteSlot> {
        let slot = self.by_loaded.get(&filament).and_then(|slot| self.loaded.palette.get(*slot));
        slot.cloned().or_else(|| {
            let record = self.filaments.current.get(&filament)?;
            let using = self.slots.first().or(self.loaded.palette.first())?.filament.profile.clone();
            Some(PaletteSlot {
                color: record.color,
                name: String::new(),
                feeder_place: None,
                filament: ProfileUse { profile: using, changes: Default::default() },
            })
        })
    }

    fn follow_file_colors(&mut self, plate: &PlateId, notices: &mut Vec<Notice>) {
        let Some(source) = self.source else {
            return;
        };
        let written = written_palette(self.context, &self.context.saved.plates[source]);
        for (slot, position) in written.iter().enumerate().take(self.slots.len()) {
            let current = self.filaments.to_current(*position).and_then(|current| self.filaments.current.get(&current));
            let (Some(before), Some(after)) = (self.filaments.saved.get(position), current) else {
                continue;
            };
            let entry = &mut self.slots[slot];
            if !same_look(entry.color, after.color) || before.color != after.color && entry.color != after.color {
                notices.push(Notice::ColorChanged {
                    plate: plate.clone(),
                    slot,
                    written: entry.color,
                    found: after.color,
                });
                entry.color = after.color;
                self.recolored.insert(slot);
            }
            if filament_changed(before, after) {
                notices.push(Notice::FilamentChanged {
                    plate: plate.clone(),
                    slot,
                    written: before.clone(),
                    found: after.clone(),
                });
            }
        }
    }

    fn purge(&self, saved: &Purge) -> Purge {
        let count = saved.volumes.len();
        let square = saved.volumes.iter().all(|row| row.len() == count);
        let grown = self.slots.len() > count && square && count > 0;
        if !grown && self.recolored.is_empty() || !square || count != self.source_count() {
            return saved.clone();
        }
        let loaded: BTreeMap<usize, usize> = self
            .by_filament
            .iter()
            .filter_map(|(filament, slot)| Some((*slot, *self.by_loaded.get(filament)?)))
            .collect();
        let cell = |from: usize, to: usize| {
            let ours = from < count && to < count;
            if from == to || ours && !self.recolored.contains(&from) && !self.recolored.contains(&to) {
                return if ours { saved.volumes[from][to].clone() } else { "0".to_owned() };
            }
            let found = loaded.get(&from).zip(loaded.get(&to));
            let found = found.and_then(|(from, to)| self.loaded.purge.volumes.get(*from)?.get(*to));
            found.cloned().unwrap_or_default()
        };
        let size = self.slots.len();
        Purge {
            volumes: (0..size).map(|from| (0..size).map(|to| cell(from, to)).collect()).collect(),
            ..saved.clone()
        }
    }

    fn source_count(&self) -> usize {
        self.source.map_or(0, |source| self.context.saved.plates[source].settings.palette.len())
    }
}

fn filament_changed(before: &FilamentRecord, after: &FilamentRecord) -> bool {
    let (old, new) = (preset_name(&before.preset), preset_name(&after.preset));
    !before.kind.trim().eq_ignore_ascii_case(after.kind.trim()) || old != new
}

pub fn written_palette<'a>(context: &'a Context, plate: &SavedPlate) -> &'a [FileFilament] {
    let written = context.saved.written.plates.iter().find(|written| written.id == plate.id);
    written.map_or(&[], |written| &written.palette)
}

fn loaded_slots(context: &Context, plate: &Plate) -> BTreeMap<FileFilament, usize> {
    let evidence = context.evidence.plates.iter().find(|evidence| evidence.plate == plate.id);
    let palette = evidence.map_or(&[][..], |evidence| &evidence.palette);
    let mut slots: BTreeMap<FileFilament, usize> =
        palette.iter().take(plate.settings.palette.len()).enumerate().map(|(slot, filament)| (*filament, slot)).collect();
    for placement in &plate.placements {
        let evidence = context.found.get(&placement.object);
        for (color, filament) in evidence.into_iter().flat_map(|evidence| &evidence.colors) {
            if let Some(slot) = placement.color_map.get(color) {
                slots.entry(*filament).or_insert(usize::from(slot.0));
            }
        }
    }
    slots
}

struct Identifiers<'a> {
    waiting: BTreeMap<(usize, Option<usize>), VecDeque<&'a PlacementId>>,
    fresh: FreshNames,
}

pub fn build(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    restored: Restored,
    notices: &mut Vec<Notice>,
) -> Document {
    let identifiers = placement_identifiers(context, matching, &restored.pieces);
    let saved_placements: BTreeMap<&PlacementId, &SavedPlacement> = context
        .saved
        .plates
        .iter()
        .flat_map(|plate| &plate.placements)
        .chain(&context.saved.unplaced)
        .map(|placement| (&placement.id, placement))
        .collect();
    let mut document = Document {
        id: context.saved.document_id.clone(),
        objects: restored.objects,
        profiles: context.saved.profiles.clone(),
        plates: Vec::new(),
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: context.saved.shelf.iter().map(|slot| slot.restore()).collect(),
        units: context.saved.units.iter().map(|unit| (unit.id.clone(), unit.clone())).collect(),
    };
    let plate_ids = plate_identifiers(context, matching);
    let place = Placing { context, matching, pieces: &restored.pieces, saved: &saved_placements };
    for (index, loaded) in context.loaded.plates.iter().enumerate() {
        let source = matching.plates[index].source();
        let mut palette = Palette::new(context, filaments, index, source);
        let id = plate_ids[index].clone();
        palette.follow_file_colors(&id, notices);
        let known = palette.slots.len();
        let mut placements = Vec::with_capacity(loaded.placements.len());
        for (placement, id) in loaded.placements.iter().zip(&identifiers.0[index]) {
            placements.push(place.on_plate(placement, id, source, &mut palette));
        }
        place.order(&mut placements, matching.plates[index].saved);
        let reserved_slots = palette.reserved(loaded);
        for (slot, entry) in palette.slots.iter().enumerate().skip(known) {
            notices.push(Notice::SlotAdded { plate: id.clone(), slot, color: entry.color });
        }
        let mut plate_settings = match source {
            Some(source) => context.saved.plates[source].settings.restore(),
            None => loaded.settings.clone(),
        };
        if source.is_some() {
            plate_settings.purge = palette.purge(&plate_settings.purge);
        }
        let doubts = plate_doubts(context, filaments, matching, index, &plate_ids, &palette, &restored.pieces);
        plate_settings.palette = palette.slots;
        if matching.plates[index].saved.is_none() {
            let settings_from = matching.plates[index].copied_from.map(|source| context.saved.plates[source].id.clone());
            notices.push(Notice::PlateAdded { plate: id.clone(), settings_from });
        }
        if !doubts.is_empty() {
            notices.push(Notice::CheckPlate { plate: id.clone(), doubts });
        }
        let machine = match source {
            Some(source) => context.saved.plates[source].machine.clone(),
            None => loaded.machine.clone(),
        };
        let accepted = matching.plates[index].saved.map(|saved| context.saved.plates[saved].restore_accepted()).unwrap_or_default();
        document.plates.push(Plate { id, label: loaded.label.clone(), machine, settings: plate_settings, reserved_slots, copied_from: Vec::new(), accepted, placements });
    }
    for (placement, id) in context.loaded.unplaced.iter().zip(&identifiers.1) {
        document.unplaced.push(place.outside(placement, id));
    }
    place.order(&mut document.unplaced, None);
    detach(context, matching, &mut document, notices);
    add_loaded_profiles(context, &mut document);
    add_new_shelf(context, filaments, &mut document);
    notices.extend(restored.notices);
    moved_pieces(context, matching, &restored.pieces, &plate_ids, notices);
    override_notices(context, restored.overrides, &plate_ids, notices);
    for (index, plate) in document.plates.iter().enumerate() {
        if let Some(saved) = matching.plates[index].saved {
            let (saved, loaded) = (&context.saved.plates[saved], &context.loaded.plates[index].id);
            settings::plate_notices(context, filaments, saved, &document, plate, loaded, notices);
        }
    }
    settings::project_notices(context, filaments, matching, &document, notices);
    document
}

fn plate_identifiers(context: &Context, matching: &Matching) -> Vec<PlateId> {
    let reserved = context.saved.plates.iter().chain(&context.saved.detached).map(|plate| &plate.id.0);
    let mut names = FreshNames::reserving(reserved);
    let plates = context.loaded.plates.iter().zip(&matching.plates);
    plates
        .map(|(loaded, matched)| match matched.saved {
            Some(saved) => context.saved.plates[saved].id.clone(),
            None => PlateId(names.fresh(&loaded.id.0)),
        })
        .collect()
}

fn placement_identifiers(
    context: &Context,
    matching: &Matching,
    pieces: &BTreeMap<ObjectId, Piece>,
) -> (Vec<Vec<PlacementId>>, Vec<PlacementId>) {
    let mut waiting: BTreeMap<(usize, Option<usize>), VecDeque<&PlacementId>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for (index, written) in context.saved.written.objects.iter().enumerate() {
        for id in &written.placements {
            if let Some((plate, _)) = matching.saved_place.get(id).filter(|_| seen.insert(id)) {
                waiting.entry((index, *plate)).or_default().push_back(id);
            }
        }
    }
    let detached = context.saved.detached.iter().flat_map(|plate| &plate.placements).map(|placement| &placement.id.0);
    let fresh = FreshNames::reserving(matching.saved_place.keys().map(|id| &id.0).chain(detached));
    let mut identifiers = Identifiers { waiting, fresh };
    let written = |placement: &Placement| pieces.get(&placement.object).and_then(|piece| piece.written);
    let locations: Vec<(Option<Option<usize>>, &Vec<Placement>)> = context
        .loaded
        .plates
        .iter()
        .zip(&matching.plates)
        .map(|(plate, matched)| (matched.saved.map(Some), &plate.placements))
        .chain(std::iter::once((Some(None), &context.loaded.unplaced)))
        .collect();
    let mut chosen: Vec<Vec<Option<PlacementId>>> = Vec::new();
    for (place, placements) in &locations {
        let stay = |placement: &Placement| {
            let queue = identifiers.waiting.get_mut(&(written(placement)?, (*place)?))?;
            queue.pop_front().cloned()
        };
        chosen.push(placements.iter().map(stay).collect());
    }
    for ((_, placements), chosen) in locations.iter().zip(&mut chosen) {
        for (placement, chosen) in placements.iter().zip(chosen).filter(|(_, chosen)| chosen.is_none()) {
            let moved = written(placement).and_then(|written| {
                let mut queues = identifiers.waiting.range_mut((written, None)..=(written, Some(usize::MAX)));
                queues.find_map(|(_, queue)| queue.pop_front())
            });
            *chosen = moved.cloned();
        }
    }
    let mut finished = Vec::new();
    for ((_, placements), chosen) in locations.iter().zip(chosen) {
        let names = placements.iter().zip(chosen).map(|(placement, chosen)| {
            chosen.unwrap_or_else(|| PlacementId(identifiers.fresh.fresh(&placement.id.0)))
        });
        finished.push(names.collect::<Vec<_>>());
    }
    let outside = finished.pop().unwrap_or_default();
    (finished, outside)
}

struct Placing<'a> {
    context: &'a Context<'a>,
    matching: &'a Matching,
    pieces: &'a BTreeMap<ObjectId, Piece>,
    saved: &'a BTreeMap<&'a PlacementId, &'a SavedPlacement>,
}

impl Placing<'_> {
    fn saved_colors(&self, id: &PlacementId, piece: &Piece) -> Option<(&SavedPlacement, Option<usize>)> {
        let written = &self.context.saved.written.objects[piece.written?];
        let id = if self.saved.contains_key(id) { id } else { written.placements.first()? };
        Some((*self.saved.get(id)?, self.matching.saved_place.get(id)?.0))
    }

    fn on_plate(&self, loaded: &Placement, id: &PlacementId, source: Option<usize>, palette: &mut Palette) -> Placement {
        let Some(piece) = self.pieces.get(&loaded.object) else {
            return Placement { id: id.clone(), ..loaded.clone() };
        };
        if piece.written.is_none() {
            let color_map = match source {
                None => loaded.color_map.clone(),
                Some(_) => palette.new_piece(loaded),
            };
            return self.placement(loaded, id, piece, color_map);
        }
        let known = self.saved_colors(id, piece).filter(|(_, home)| home.is_some() && *home == source);
        let mut color_map: BTreeMap<ColorId, SlotIndex> = BTreeMap::new();
        if let Some((saved, _)) = known {
            let valid = saved.colors.iter().filter(|(_, slot)| usize::from(slot.0) < palette.slots.len());
            color_map.extend(valid.map(|(color, slot)| (*color, *slot)));
        }
        let written = piece.written.map(|written| &self.context.saved.written.objects[written].colors);
        let is_new = |color: &ColorId| written.is_some_and(|written| !written.contains_key(color)) && !color_map.contains_key(color);
        let has_new = piece.colors.keys().any(is_new);
        if known.is_some() && piece.unchanged_colors && has_new {
            let shown = palette.filaments_at(loaded.color_map.values());
            let new: Vec<_> = piece.colors.iter().filter(|(color, filament)| is_new(color) && shown.contains(filament)).collect();
            for (color, filament) in new {
                if let Some(slot) = palette.slot(*filament, source) {
                    color_map.insert(*color, slot);
                }
            }
        }
        if known.is_none() || !piece.unchanged_colors {
            if !piece.unchanged_colors {
                color_map.clear();
            }
            let home = piece.written.and_then(|written| self.matching.written_home[written]);
            let shown = palette.filaments_at(loaded.color_map.values());
            for (color, filament) in piece.colors.iter().filter(|(_, filament)| shown.contains(filament)) {
                if let Some(slot) = palette.slot(*filament, home) {
                    color_map.insert(*color, slot);
                }
            }
        }
        self.placement(loaded, id, piece, color_map)
    }

    fn outside(&self, loaded: &Placement, id: &PlacementId) -> Placement {
        let Some(piece) = self.pieces.get(&loaded.object) else {
            return Placement { id: id.clone(), ..loaded.clone() };
        };
        let known = self.saved_colors(id, piece).filter(|(_, home)| home.is_none() && piece.unchanged_colors);
        let color_map = match known {
            Some((saved, _)) => saved.colors.clone(),
            None => {
                let evidence = self.context.found.get(&loaded.object);
                let slot = |filament: &FileFilament| {
                    let (color, _) = evidence?.colors.iter().find(|(_, other)| *other == filament)?;
                    loaded.color_map.get(color).copied()
                };
                piece.colors.iter().filter_map(|(color, filament)| Some((*color, slot(filament)?))).collect()
            }
        };
        self.placement(loaded, id, piece, color_map)
    }

    fn placement(
        &self,
        loaded: &Placement,
        id: &PlacementId,
        piece: &Piece,
        color_map: BTreeMap<ColorId, SlotIndex>,
    ) -> Placement {
        Placement {
            id: id.clone(),
            object: piece.object.clone(),
            transform: loaded.transform.clone(),
            printable: loaded.printable,
            color_map,
        }
    }

    fn order(&self, placements: &mut [Placement], plate: Option<usize>) {
        placements.sort_by_key(|placement| match self.matching.saved_place.get(&placement.id) {
            Some((home, order)) if *home == plate => *order,
            _ => usize::MAX,
        });
    }
}

fn plate_doubts(
    context: &Context,
    filaments: &Filaments,
    matching: &Matching,
    index: usize,
    plate_ids: &[PlateId],
    palette: &Palette,
    pieces: &BTreeMap<ObjectId, Piece>,
) -> Vec<PlateDoubt> {
    let found = &matching.plates[index].doubts;
    let saved = |plates: &[usize]| plates.iter().map(|plate| context.saved.plates[*plate].id.clone()).collect::<Vec<_>>();
    let mut doubts = Vec::new();
    if found.label_only {
        doubts.push(PlateDoubt::LabelOnly);
    }
    if found.weak {
        doubts.push(PlateDoubt::WeakMatch);
    }
    if !found.rival_saved.is_empty() || !found.rival_current.is_empty() {
        let current = found.rival_current.iter().map(|plate| plate_ids[*plate].clone()).collect();
        doubts.push(PlateDoubt::CloseRivals { saved: saved(&found.rival_saved), current });
    }
    if let Some(plate) = found.label_of {
        doubts.push(PlateDoubt::LabelOfAnotherPlate { plate: context.saved.plates[plate].id.clone() });
    }
    if !found.several_sources.is_empty() {
        doubts.push(PlateDoubt::PiecesFromSeveralPlates { plates: saved(&found.several_sources) });
    }
    for object in &found.unclear_pieces {
        if let Some(piece) = pieces.get(object) {
            doubts.push(PlateDoubt::PieceUnclear { object: piece.object.clone() });
        }
    }
    let used: BTreeSet<FileFilament> = context.loaded.plates[index]
        .placements
        .iter()
        .filter_map(|placement| pieces.get(&placement.object))
        .flat_map(|piece| piece.colors.values().copied())
        .chain(palette.filaments_at(&context.loaded.plates[index].reserved_slots))
        .collect();
    for filament in used.intersection(&filaments.unclear) {
        if let Some(slot) = palette.by_filament.get(filament) {
            doubts.push(PlateDoubt::FilamentUnclear { slot: *slot });
        }
    }
    if palette.full {
        doubts.push(PlateDoubt::FilamentUnclear { slot: palette.slots.len() });
    }
    doubts
}

fn detach(context: &Context, matching: &Matching, document: &mut Document, notices: &mut Vec<Notice>) {
    let matched: BTreeSet<usize> = matching.plates.iter().filter_map(|plate| plate.saved).collect();
    for (index, saved) in context.saved.plates.iter().enumerate().filter(|(index, _)| !matched.contains(index)) {
        let from_here = |placement: &&Placement| {
            matching.saved_place.get(&placement.id).is_some_and(|(home, _)| *home == Some(index))
        };
        notices.push(Notice::PlateDetached {
            plate: saved.id.clone(),
            label: saved.label.clone(),
            pieces: document.unplaced.iter().filter(from_here).map(|placement| placement.id.clone()).collect(),
        });
        document.detached.push(detached_plate(saved, Vec::new()));
    }
    let mut kept = Vec::new();
    for saved in &context.saved.detached {
        let placements = saved.placements.iter().filter(|placement| document.objects.contains_key(&placement.object));
        let placements = placements.filter_map(|placement| {
            let position = placement.position.as_ref()?;
            Some(Placement {
                id: placement.id.clone(),
                object: placement.object.clone(),
                transform: position.transform.clone(),
                printable: position.printable,
                color_map: placement.colors.clone(),
            })
        });
        kept.push(detached_plate(saved, placements.collect()));
    }
    kept.append(&mut document.detached);
    document.detached = kept;
}

fn detached_plate(saved: &SavedPlate, placements: Vec<Placement>) -> Plate {
    Plate {
        id: saved.id.clone(),
        label: saved.label.clone(),
        machine: saved.machine.clone(),
        settings: saved.settings.restore(),
        reserved_slots: Default::default(),
        copied_from: Vec::new(),
        accepted: saved.restore_accepted(),
        placements,
    }
}

fn add_loaded_profiles(context: &Context, document: &mut Document) {
    let mut wanted = BTreeSet::new();
    for plate in &document.plates {
        wanted.extend([plate.settings.printer.profile.clone(), plate.settings.process.profile.clone()]);
        wanted.extend(plate.settings.palette.iter().map(|slot| slot.filament.profile.clone()));
    }
    for id in wanted {
        if let (false, Some(profile)) = (document.profiles.contains_key(&id), context.loaded.profiles.get(&id)) {
            document.profiles.insert(id, profile.clone());
        }
    }
}

fn add_new_shelf(context: &Context, filaments: &Filaments, document: &mut Document) {
    let mut new: Vec<&FilamentRecord> =
        filaments.current.iter().filter(|(position, _)| filaments.to_saved(**position).is_none()).map(|(_, record)| record).collect();
    for slot in &context.loaded.shelf {
        if let Some(place) = new.iter().position(|record| record.color == slot.color) {
            new.remove(place);
            document.shelf.push(slot.clone());
            if let Some(profile) = context.loaded.profiles.get(&slot.filament.profile) {
                document.profiles.entry(slot.filament.profile.clone()).or_insert_with(|| profile.clone());
            }
        }
    }
}

fn object_plates<'a>(context: &'a Context, object: &'a ObjectId) -> impl Iterator<Item = usize> + 'a {
    let plates = context.loaded.plates.iter().enumerate();
    plates.filter(|(_, plate)| plate.placements.iter().any(|placement| placement.object == *object)).map(|(index, _)| index)
}

fn moved_pieces(
    context: &Context,
    matching: &Matching,
    pieces: &BTreeMap<ObjectId, Piece>,
    plate_ids: &[PlateId],
    notices: &mut Vec<Notice>,
) {
    let mut moves = BTreeSet::new();
    for (loaded, piece) in pieces {
        let Some(written) = piece.written else {
            continue;
        };
        let homes: BTreeSet<Option<usize>> = context.saved.written.objects[written]
            .placements
            .iter()
            .filter_map(|id| Some(matching.saved_place.get(id)?.0))
            .collect();
        let from = matching.written_home[written].map(|home| context.saved.plates[home].id.clone());
        for index in object_plates(context, loaded) {
            if !homes.contains(&matching.plates[index].source()) {
                moves.insert((piece.object.clone(), from.clone(), Some(plate_ids[index].clone())));
            }
        }
        let outside = context.loaded.unplaced.iter().any(|placement| placement.object == *loaded);
        if outside && !homes.contains(&None) {
            moves.insert((piece.object.clone(), from, None));
        }
    }
    notices.extend(moves.into_iter().map(|(object, from, to)| Notice::PieceMoved { object, from, to }));
}

fn override_notices(
    context: &Context,
    overrides: Vec<super::restore::OverrideNotice>,
    plate_ids: &[PlateId],
    notices: &mut Vec<Notice>,
) {
    let is_unknown_there = |setting: &str| !context.evidence.project.contains_key(setting) && context.saved.written.project.contains_key(setting);
    for entry in overrides {
        if matches!(&entry.change, Change::Removed { setting, .. } if is_unknown_there(setting)) {
            continue;
        }
        let plates = object_plates(context, &entry.loaded).map(|index| plate_ids[index].clone()).collect();
        let (object, part) = (entry.object, entry.part);
        notices.push(match entry.change {
            Change::Changed { setting, written, found } => {
                Notice::OverrideChanged { object, part, plates, setting, written, found }
            }
            Change::Removed { setting, written } => Notice::OverrideRemoved { object, part, plates, setting, written },
        });
    }
}
