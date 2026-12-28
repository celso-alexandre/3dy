use std::collections::{BTreeMap, BTreeSet};

use slicer_model::{
    ColorId, Document, Machine, MachineId, ObjectId, PaletteSlot, Placement, PlacementId, Plate, PlateId, ProfileUse,
    SettingValue, SlotIndex, Transform, Unit, UnitId, UnitMember,
};

use crate::color::suggest_merges;
use crate::item::placements;
use crate::palette::{position, purge_is_complete, slot_at, unused_colors, used_slots};
use crate::settings::effective;
use crate::shape::share_shape;
use crate::units::{missing_placements, placed};
use crate::{Command, Item, MissingPlacements, PlateTarget, Revision};

#[derive(Clone, Debug, PartialEq)]
pub enum Fix {
    Run(Vec<Command>),
    Append(Vec<Command>),
    Insert(Vec<Command>),
    Replace(Vec<Command>),
    UseItem(Vec<Item>),
    UseSetting(Vec<String>),
    UseMachine(Vec<MachineId>),
    ReplaceColorWith { plate: PlateId, slots: Vec<SlotIndex> },
    MapColors { piece: Option<PlacementId>, colors: Vec<ColorId> },
    AddProfileFirst,
    DeclareColors(Vec<ColorId>),
    CalculatePurge { plate: PlateId },
    ReadAgain { since: Revision },
    RetryWhenReleased,
    WaitForPerson,
    UseTransform(Transform),
    ProvidePositions(Vec<MissingPlacements>),
    UndoLatest,
    Restore { revision: Revision },
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Problem {
    TooManyColors { plate: PlateId, machine: MachineId, colors: usize, places: usize },
    UnusedColors { plate: PlateId, machine: MachineId, slots: Vec<SlotIndex> },
    UnknownMachine { plate: PlateId, machine: MachineId },
    PrinterMismatch { plate: PlateId, machine_model: String, profile_model: String, profile_nozzle: String },
    NoSuchPlace { plate: PlateId, slot: SlotIndex, place: u8 },
    PlaceShared { plate: PlateId, place: u8, slots: Vec<SlotIndex> },
    PurgeIncomplete { plate: PlateId },
    UnmappedColors { piece: PlacementId, colors: Vec<ColorId> },
    BrokenReference { from: Item, missing: Item },
    CopiesDiffer { object: ObjectId, groups: Vec<Vec<PlacementId>> },
    IncompleteUnits { unit: UnitId, count: u32, complete: u32, missing: Vec<MissingPlacements> },
}

pub(crate) fn fitting_machines(machines: &[Machine], colors: usize) -> Vec<MachineId> {
    machines.iter().filter(|machine| machine.places.len() >= colors).map(|machine| machine.id.clone()).collect()
}

pub(crate) fn reduce_colors(document: &Document, plate: &Plate, target: &PlateTarget, places: usize) -> Command {
    let into = suggest_merges(&plate.settings.palette, &used_slots(document, plate), places);
    Command::MergeColors { plate: target.clone(), into }
}

impl Problem {
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooManyColors { .. } => "too_many_colors",
            Self::UnusedColors { .. } => "unused_colors",
            Self::UnknownMachine { .. } => "unknown_machine",
            Self::PrinterMismatch { .. } => "printer_mismatch",
            Self::NoSuchPlace { .. } => "no_such_place",
            Self::PlaceShared { .. } => "place_shared",
            Self::PurgeIncomplete { .. } => "purge_incomplete",
            Self::UnmappedColors { .. } => "unmapped_colors",
            Self::BrokenReference { .. } => "broken_reference",
            Self::CopiesDiffer { .. } => "copies_differ",
            Self::IncompleteUnits { .. } => "incomplete_units",
        }
    }

    pub fn fixes(&self, document: &Document, machines: &[Machine]) -> Vec<Fix> {
        match self {
            Self::TooManyColors { plate, colors, places, .. } => {
                let target = PlateTarget::Existing(plate.clone());
                let machine = fitting_machines(machines, *colors).into_iter().map(|machine| {
                    Fix::Run(vec![Command::SetMachine { plate: target.clone(), machine: Some(machine) }])
                });
                let reduce = document
                    .plates
                    .iter()
                    .find(|candidate| candidate.id == *plate)
                    .map(|plate| Fix::Run(vec![reduce_colors(document, plate, &target, *places)]));
                machine.chain(reduce).collect()
            }
            Self::UnusedColors { plate, .. } => {
                vec![Fix::Run(vec![Command::RemoveUnusedColors { plate: plate.clone().into() }])]
            }
            Self::UnknownMachine { .. } => {
                vec![Fix::UseMachine(machines.iter().map(|machine| machine.id.clone()).collect())]
            }
            Self::PrinterMismatch { profile_model, profile_nozzle, .. } => vec![Fix::UseMachine(
                machines
                    .iter()
                    .filter(|machine| machine.printer_model == *profile_model && machine.has_nozzle(profile_nozzle))
                    .map(|machine| machine.id.clone())
                    .collect(),
            )],
            Self::NoSuchPlace { plate, slot, .. } => {
                vec![Fix::Run(vec![Command::SetFeederPlaces {
                    plate: plate.clone().into(),
                    places: BTreeMap::from([(*slot, None)]),
                }])]
            }
            Self::PlaceShared { plate, slots, .. } => vec![Fix::Run(vec![Command::SetFeederPlaces {
                plate: plate.clone().into(),
                places: slots.iter().skip(1).map(|slot| (*slot, None)).collect(),
            }])],
            Self::PurgeIncomplete { plate } => vec![Fix::CalculatePurge { plate: plate.clone() }],
            Self::UnmappedColors { piece, colors } => {
                vec![Fix::MapColors { piece: Some(piece.clone()), colors: colors.clone() }]
            }
            Self::BrokenReference { .. } => Vec::new(),
            Self::CopiesDiffer { groups, .. } => {
                let equal = groups
                    .iter()
                    .filter_map(|group| group.first())
                    .map(|piece| Fix::Run(vec![Command::MatchShapes { piece: piece.clone().into() }]));
                let separate = groups.iter().skip(1).map(|group| Command::Separate {
                    name: None,
                    placements: group.iter().cloned().map(Into::into).collect(),
                });
                equal.chain([Fix::Run(separate.collect())]).collect()
            }
            Self::IncompleteUnits { missing, .. } => vec![Fix::ProvidePositions(missing.clone())],
        }
    }
}

pub(crate) fn find_problems(document: &Document, machines: &[Machine]) -> Vec<Problem> {
    let mut problems = Vec::new();
    for plate in &document.plates {
        plate_problems(document, machines, plate, &mut problems);
    }
    for placement in placements(document).filter(|placement| !document.objects.contains_key(&placement.object)) {
        problems.push(Problem::BrokenReference {
            from: Item::Piece(placement.id.clone()),
            missing: Item::Object(placement.object.clone()),
        });
    }
    document.unplaced.iter().for_each(|placement| broken_colors(placement, &document.shelf, &mut problems));
    copies_differ(document, &mut problems);
    for unit in document.units.values().filter(|unit| has_amounts(unit)) {
        let missing = missing_placements(document, unit, unit.count);
        if !missing.is_empty() {
            let placed = placed(document);
            let whole = |member: &UnitMember| placed.get(&member.object).copied().unwrap_or(0) / member.quantity.get();
            let complete = unit.members.iter().map(whole).min().unwrap_or(0);
            let (unit, count) = (unit.id.clone(), unit.count);
            problems.push(Problem::IncompleteUnits { unit, count, complete, missing });
        }
    }
    problems
}

fn has_amounts(unit: &Unit) -> bool {
    unit.members.len() > 1 || unit.members.iter().any(|member| member.quantity.get() > 1)
}

fn copies_differ(document: &Document, problems: &mut Vec<Problem>) {
    let mut shapes: BTreeMap<&ObjectId, Vec<(&Transform, Vec<PlacementId>)>> = BTreeMap::new();
    for placement in placements(document) {
        let groups = shapes.entry(&placement.object).or_default();
        match groups.iter_mut().find(|(shape, _)| share_shape(shape, &placement.transform)) {
            Some((_, group)) => group.push(placement.id.clone()),
            None => groups.push((&placement.transform, vec![placement.id.clone()])),
        }
    }
    for (object, groups) in shapes.into_iter().filter(|(_, groups)| groups.len() > 1) {
        let groups = groups.into_iter().map(|(_, group)| group).collect();
        problems.push(Problem::CopiesDiffer { object: object.clone(), groups });
    }
}

fn plate_problems(document: &Document, machines: &[Machine], plate: &Plate, problems: &mut Vec<Problem>) {
    let id = &plate.id;
    let palette = &plate.settings.palette;
    if let Some(wanted) = &plate.machine {
        match machines.iter().find(|machine| machine.id == *wanted) {
            Some(machine) => machine_problems(document, machine, plate, problems),
            None => problems.push(Problem::UnknownMachine { plate: id.clone(), machine: wanted.clone() }),
        }
    }
    let mut places: BTreeMap<u8, Vec<SlotIndex>> = BTreeMap::new();
    for (index, slot) in palette.iter().enumerate() {
        if let Some(place) = slot.feeder_place {
            places.entry(place).or_default().push(slot_at(index));
        }
    }
    problems.extend(
        places.into_iter().filter(|(_, slots)| slots.len() > 1).map(|(place, slots)| Problem::PlaceShared {
            plate: id.clone(),
            place,
            slots,
        }),
    );
    if !purge_is_complete(plate) {
        problems.push(Problem::PurgeIncomplete { plate: id.clone() });
    }
    let used =
        [&plate.settings.printer, &plate.settings.process].into_iter().chain(palette.iter().map(|slot| &slot.filament));
    let missing: BTreeSet<_> =
        used.map(|used| &used.profile).filter(|profile| !document.profiles.contains_key(profile)).collect();
    problems.extend(missing.into_iter().map(|profile| Problem::BrokenReference {
        from: Item::Plate(id.clone()),
        missing: Item::Profile(profile.clone()),
    }));
    plate.placements.iter().for_each(|placement| broken_colors(placement, palette, problems));
}

fn broken_colors(placement: &Placement, filaments: &[PaletteSlot], problems: &mut Vec<Problem>) {
    let broken = placement.color_map.iter().filter(|(_, slot)| position(**slot) >= filaments.len());
    let colors: Vec<ColorId> = broken.map(|(color, _)| *color).collect();
    if !colors.is_empty() {
        problems.push(Problem::UnmappedColors { piece: placement.id.clone(), colors });
    }
}

fn machine_problems(document: &Document, machine: &Machine, plate: &Plate, problems: &mut Vec<Problem>) {
    let palette = &plate.settings.palette;
    let (colors, places) = (used_slots(document, plate).len(), machine.places.len());
    if colors > places {
        problems.push(Problem::TooManyColors { plate: plate.id.clone(), machine: machine.id.clone(), colors, places });
    }
    let slots = unused_colors(document, plate);
    if palette.len() > places && !slots.is_empty() {
        problems.push(Problem::UnusedColors { plate: plate.id.clone(), machine: machine.id.clone(), slots });
    }
    for (index, slot) in palette.iter().enumerate() {
        if let Some(place) = slot.feeder_place.filter(|place| usize::from(*place) >= machine.places.len()) {
            problems.push(Problem::NoSuchPlace { plate: plate.id.clone(), slot: slot_at(index), place });
        }
    }
    let nozzle = effective(&document.profiles, &plate.settings.printer, "nozzle_diameter").map_or("", |nozzle| match nozzle {
        SettingValue::One(size) => size,
        SettingValue::Many(sizes) => sizes.first().map_or("", String::as_str),
    });
    let is_other = |model: &&str| *model != machine.printer_model || !machine.has_nozzle(nozzle);
    if let Some(model) = printer_model(document, &plate.settings.printer).filter(is_other) {
        problems.push(Problem::PrinterMismatch {
            plate: plate.id.clone(),
            machine_model: machine.printer_model.clone(),
            profile_model: model.to_owned(),
            profile_nozzle: nozzle.to_owned(),
        });
    }
}

fn printer_model<'a>(document: &'a Document, printer: &'a ProfileUse) -> Option<&'a str> {
    match effective(&document.profiles, printer, "printer_model")? {
        SettingValue::One(model) => Some(model),
        SettingValue::Many(_) => None,
    }
}
