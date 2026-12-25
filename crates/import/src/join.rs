use std::collections::BTreeMap;

use slicer_editor::{Command, PlateTarget, PurgeChange, Target as Named, UnitTarget, share_shape};
use slicer_layout::RoomProblem;
use slicer_model::{
    ColorId, Document, Machine, Object, ObjectId, PaletteSlot, Plate, PlateId, SettingValue, Settings, SlotIndex, Transform, Unit,
};
use slicer_profiles::{Intent, Target, intent};
use slicer_threemf::{fill_blank_purge, is_object_capable};

use crate::build::normal;
use crate::scene::{Wanted, find_room, first, value};

const SUPPORT_ROLLS: [&str; 2] = ["support_filament", "support_interface_filament"];
const SUPPORT_SWITCHES: [&str; 2] = ["enable_support", "raft_layers"];
const WHOLE_PLATE: [&str; 5] = ["layer_height", "initial_layer_print_height", "flush_into_infill", "flush_into_objects", "flush_into_support"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Into {
    Plate(PlateId),
    NewPlates,
}

#[derive(Clone, Debug, PartialEq)]
pub enum JoinProblem {
    NoSuchPlate,
    NothingToAdd,
    NoRoom(RoomProblem),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carried {
    pub pieces: usize,
    pub plates_added: usize,
    pub colors_added: usize,
    pub colors_shared: usize,
    pub colors_used: usize,
    pub places: Option<usize>,
    pub settings_on_pieces: Vec<String>,
    pub settings_left: Vec<(String, String, String)>,
    pub layer_changes_left: bool,
    pub pieces_left: usize,
    pub moved_others: bool,
    pub kept_other_printer: bool,
}

#[derive(Clone, Debug)]
pub struct Joined {
    pub commands: Vec<Command>,
    pub carried: Carried,
}

fn object_name(index: usize) -> String {
    format!("joined object {index}")
}

fn new_object(index: usize) -> slicer_editor::ObjectTarget {
    slicer_editor::ObjectTarget::New(object_name(index))
}

struct Group {
    object: Object,
    original: ObjectId,
    transforms: Vec<Transform>,
    printable: Vec<bool>,
    colors: BTreeMap<ColorId, SlotIndex>,
    plate: usize,
}

fn units(other: &Document, groups: &[Group]) -> Vec<Command> {
    let mut commands = Vec::new();
    let whole = |unit: &Unit| {
        let members: Option<Vec<(usize, u32)>> = unit
            .members
            .iter()
            .map(|member| {
                let mut own = groups.iter().enumerate().filter(|(_, group)| group.original == member.object);
                let (index, _) = own.next()?;
                let count: usize = groups.iter().filter(|group| group.original == member.object).map(|group| group.transforms.len()).sum();
                let is_one = groups.iter().filter(|group| group.original == member.object).all(|group| group.object.id == groups[index].object.id);
                (is_one && count as u32 == unit.count * member.quantity.get()).then_some((index, member.quantity.get()))
            })
            .collect();
        members
    };
    for unit in other.units.values() {
        let Some(members) = whole(unit) else { continue };
        for (index, quantity) in members.iter().filter(|(_, quantity)| *quantity > 1) {
            if let Some(quantity) = std::num::NonZeroU32::new(*quantity) {
                commands.push(Command::SetMemberQuantity { object: new_object(*index), quantity });
            }
        }
        if let [first, rest @ ..] = &members[..]
            && !rest.is_empty()
        {
            let unit = |(index, _): &(usize, u32)| UnitTarget::OfObject(new_object(*index));
            commands.push(Command::JoinUnits { into: unit(first), units: rest.iter().map(unit).collect(), positions: Vec::new() });
        }
    }
    commands
}

fn material(document: &Document, slot: &PaletteSlot) -> Option<String> {
    value(&document.profiles, &slot.filament, "filament_type").map(|kind| first(kind).trim().to_owned())
}

fn is_alike(document: &Document, own: &PaletteSlot, other: &Document, wanted: &PaletteSlot) -> bool {
    own.color == wanted.color && material(document, own) == material(other, wanted)
}

fn differing(document: &Document, own: &Plate, other: &Document, plate: &Plate) -> (Settings, Vec<(String, String, String)>) {
    let process = &plate.settings.process;
    let known = other.profiles.get(&process.profile).map(|profile| profile.values.keys());
    let always = known.into_iter().flatten().filter(|key| matches!(intent(key), Intent::Always));
    let mut keys: Vec<&String> = always.chain(process.changes.keys()).collect();
    keys.sort();
    keys.dedup();
    let (mut carried, mut left) = (Settings::new(), Vec::new());
    for key in keys {
        let theirs = value(&other.profiles, process, key);
        let ours = value(&document.profiles, &own.settings.process, key);
        let Some(theirs) = theirs.filter(|theirs| ours.is_none_or(|ours| first(ours).trim() != first(theirs).trim())) else { continue };
        if is_object_capable(key) && !WHOLE_PLATE.contains(&key.as_str()) {
            carried.insert(key.clone(), theirs.clone());
        } else if !SUPPORT_ROLLS.contains(&key.as_str()) && matches!(intent(key), Intent::Always | Intent::WhenChanged | Intent::Palette) {
            left.push((key.clone(), first(theirs).to_owned(), ours.map_or(String::new(), |ours| first(ours).to_owned())));
        }
    }
    (carried, left)
}

fn printer_model<'a>(document: &'a Document, plate: &'a Plate) -> Option<&'a str> {
    value(&document.profiles, &plate.settings.printer, "printer_model").map(first)
}

pub fn join(document: &Document, other: &Document, into: &Into, target: Option<&Target>, machines: &[Machine]) -> Result<Joined, JoinProblem> {
    if other.plates.iter().all(|plate| plate.placements.is_empty()) {
        return Err(JoinProblem::NothingToAdd);
    }
    let own = match into {
        Into::Plate(id) => Some(document.plates.iter().find(|plate| plate.id == *id).ok_or(JoinProblem::NoSuchPlate)?),
        Into::NewPlates => None,
    };
    let is_foreign = |plate: &Plate| {
        let wanted = target.map(|target| target.machine.printer_model.as_str());
        wanted.is_some_and(|wanted| printer_model(other, plate) != Some(wanted))
    };
    let mut carried = Carried::default();
    let converted = match target.filter(|_| other.plates.iter().any(is_foreign)) {
        Some(target) => match normal(other.clone(), target, machines) {
            Ok(converted) => Some(converted),
            Err(_) => {
                carried.kept_other_printer = true;
                None
            }
        },
        None => {
            carried.kept_other_printer = own.is_some_and(|own| other.plates.iter().any(|plate| printer_model(other, plate) != printer_model(document, own)));
            None
        }
    };
    let other = converted.as_ref().unwrap_or(other);
    carried.layer_changes_left = other.plates.iter().any(|plate| !plate.reserved_slots.is_empty());
    carried.pieces_left = other.unplaced.len();
    carried.pieces = other.plates.iter().map(|plate| plate.placements.len()).sum();
    match own {
        Some(own) => onto(document, own, other, target, machines, carried),
        None => Ok(as_plates(other, target, carried)),
    }
}

fn gather(other: &Document, mut change: impl FnMut(usize, &mut Object), colors: impl Fn(usize, SlotIndex) -> SlotIndex) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    for (index, plate) in other.plates.iter().enumerate() {
        for placement in &plate.placements {
            let known = groups
                .iter_mut()
                .find(|group| group.plate == index && group.original == placement.object && share_shape(&group.transforms[0], &placement.transform));
            if let Some(group) = known {
                group.transforms.push(placement.transform.clone());
                group.printable.push(placement.printable);
                continue;
            }
            let Some(object) = other.objects.get(&placement.object) else { continue };
            let mut object = object.clone();
            change(index, &mut object);
            groups.push(Group {
                original: placement.object.clone(),
                object,
                transforms: vec![placement.transform.clone()],
                printable: vec![placement.printable],
                colors: placement.color_map.iter().map(|(color, slot)| (*color, colors(index, *slot))).collect(),
                plate: index,
            });
        }
    }
    groups
}

fn masters(groups: &[Group]) -> Vec<usize> {
    let mut masters: Vec<usize> = Vec::new();
    for (index, group) in groups.iter().enumerate() {
        let same = |known: &usize| {
            let known = &groups[*known];
            known.original == group.original
                && share_shape(&known.transforms[0], &group.transforms[0])
                && known.object.overrides == group.object.overrides
                && known.colors.keys().eq(group.colors.keys())
        };
        let master = (0..index).filter(|known| masters[*known] == *known).find(same).unwrap_or(index);
        masters.push(master);
    }
    masters
}

fn add_objects(groups: &[Group], masters: &[usize], commands: &mut Vec<Command>) {
    for (index, group) in groups.iter().enumerate().filter(|(index, _)| masters[*index] == *index) {
        commands.push(Command::AddObject {
            name: Some(object_name(index)),
            object: Box::new(group.object.clone()),
            colors: group.colors.keys().copied().collect(),
        });
    }
}

fn add_pieces(plate: &PlateTarget, (index, group): (usize, &Group), master: usize, transforms: Vec<Transform>, commands: &mut Vec<Command>) {
    for (number, (transform, printable)) in transforms.into_iter().zip(&group.printable).enumerate() {
        let name = format!("joined piece {index} {number}");
        commands.push(Command::AddPiece {
            name: Some(name.clone()),
            plate: Some(plate.clone()),
            object: new_object(master),
            transform,
            color_map: group.colors.clone(),
        });
        if !printable {
            commands.push(Command::SetPrintable { piece: Named::New(name), printable: false });
        }
    }
}

fn support_slots(document: &Document, plate: &Plate) -> [Option<SlotIndex>; 2] {
    SUPPORT_ROLLS.map(|key| {
        let number: u8 = first(value(&document.profiles, &plate.settings.process, key)?).trim().parse().ok()?;
        number.checked_sub(1).map(SlotIndex).filter(|slot| usize::from(slot.0) < plate.settings.palette.len())
    })
}

fn has_supports(document: &Document, plate: &Plate, object: &Object) -> bool {
    SUPPORT_SWITCHES.iter().any(|key| {
        let own = object.overrides.get(*key).or_else(|| value(&document.profiles, &plate.settings.process, key));
        own.is_some_and(|own| first(own).trim().parse::<f64>().is_ok_and(|number| number > 0.0))
    })
}

fn onto(document: &Document, own: &Plate, other: &Document, target: Option<&Target>, machines: &[Machine], mut carried: Carried) -> Result<Joined, JoinProblem> {
    let mut settings = own.settings.clone();
    let mut profiles = BTreeMap::new();
    let mut places: BTreeMap<(usize, SlotIndex), SlotIndex> = BTreeMap::new();
    let is_same_printer = |plate: &Plate| printer_model(document, own) == printer_model(other, plate);
    for (index, plate) in other.plates.iter().enumerate() {
        let mut used: std::collections::BTreeSet<SlotIndex> = plate.placements.iter().flat_map(|placement| placement.color_map.values().copied()).collect();
        let supported = plate.placements.iter().filter_map(|placement| other.objects.get(&placement.object)).any(|object| has_supports(other, plate, object));
        used.extend(support_slots(other, plate).into_iter().flatten().filter(|_| supported));
        for slot in used {
            let Some(wanted) = plate.settings.palette.get(usize::from(slot.0)) else { continue };
            let taken: Vec<SlotIndex> = places.iter().filter(|((known, _), _)| *known == index).map(|(_, slot)| *slot).collect();
            let known = (0..settings.palette.len()).find(|known| {
                let holder = if *known < own.settings.palette.len() { document } else { other };
                !taken.contains(&SlotIndex(*known as u8)) && is_alike(holder, &settings.palette[*known], other, wanted)
            });
            let place = known.unwrap_or_else(|| {
                let mut new = PaletteSlot { feeder_place: None, ..wanted.clone() };
                if !is_same_printer(plate)
                    && let Some(like) = own.settings.palette.iter().find(|like| material(document, like) == material(other, wanted))
                {
                    new.filament = like.filament.clone();
                    new.name.clone_from(&like.name);
                } else if let Some(profile) = other.profiles.get(&new.filament.profile) {
                    profiles.insert(new.filament.profile.clone(), profile.clone());
                }
                settings.palette.push(new);
                carried.colors_added += 1;
                settings.palette.len() - 1
            });
            carried.colors_shared += usize::from(known.is_some());
            places.insert((index, slot), SlotIndex(place as u8));
        }
    }
    let differences: Vec<_> = other.plates.iter().map(|plate| differing(document, own, other, plate)).collect();
    let mut on_pieces = std::collections::BTreeSet::new();
    let mut groups = gather(
        other,
        |plate, object| {
            for (key, value) in &differences[plate].0 {
                if !object.overrides.contains_key(key) {
                    object.overrides.insert(key.clone(), value.clone());
                    on_pieces.insert(key.clone());
                }
            }
        },
        |plate, slot| places.get(&(plate, slot)).copied().unwrap_or(slot),
    );
    let ours = support_slots(document, own);
    for group in &mut groups {
        let theirs = &other.plates[group.plate];
        if !has_supports(other, theirs, &group.object) {
            continue;
        }
        for ((key, wanted), ours) in SUPPORT_ROLLS.into_iter().zip(support_slots(other, theirs)).zip(ours) {
            let wanted = wanted.and_then(|slot| places.get(&(group.plate, slot)).copied());
            if wanted == ours || group.object.overrides.contains_key(key) {
                continue;
            }
            let color = wanted.map(|slot| {
                let known = group.colors.iter().find(|(_, own)| **own == slot).map(|(color, _)| *color);
                known.unwrap_or_else(|| {
                    let new = ColorId(group.colors.keys().last().map_or(1, |last| last.0.saturating_add(1)));
                    group.colors.insert(new, slot);
                    new
                })
            });
            let number = color.map_or(0, |color| color.0);
            group.object.overrides.insert(key.to_owned(), SettingValue::One(number.to_string()));
            on_pieces.insert(key.to_owned());
        }
    }
    carried.settings_on_pieces = on_pieces.into_iter().collect();
    carried.settings_left = differences.into_iter().flat_map(|(_, left)| left).collect();
    carried.settings_left.sort();
    carried.settings_left.dedup();
    let mut used: std::collections::BTreeSet<SlotIndex> = own.placements.iter().flat_map(|placement| placement.color_map.values().copied()).collect();
    used.extend(groups.iter().flat_map(|group| group.colors.values().copied()));
    carried.colors_used = used.len();
    carried.places = own.machine.as_ref().and_then(|id| machines.iter().find(|machine| machine.id == *id)).or(target.map(|target| &target.machine)).map(|machine| machine.places.len());

    let masters = masters(&groups);
    let mut all_profiles = document.profiles.clone();
    all_profiles.extend(profiles.iter().map(|(id, profile)| (id.clone(), profile.clone())));
    let plate = || Named::from(own.id.clone());
    let mut commands = Vec::new();
    if !profiles.is_empty() {
        commands.push(Command::AddProfiles { profiles: profiles.into_iter().collect() });
    }
    commands.extend(settings.palette[own.settings.palette.len()..].iter().map(|slot| Command::AddColor { plate: plate(), slot: slot.clone() }));
    if carried.colors_added > 0 {
        settings.purge.volumes = widened(std::mem::take(&mut settings.purge.volumes), own.settings.palette.len(), settings.palette.len());
        fill_blank_purge(&mut settings, &all_profiles);
        let volumes = Some(settings.purge.volumes.clone());
        commands.push(Command::SetPurge { plate: plate(), change: PurgeChange { volumes, ..PurgeChange::default() } });
    }
    add_objects(&groups, &masters, &mut commands);

    let keeps_places = own.placements.is_empty() && other.plates.len() == 1;
    let transforms = if keeps_places {
        groups.iter().map(|group| group.transforms.clone()).collect()
    } else {
        let mut tried = document.clone();
        tried.profiles = all_profiles;
        tried.plates.iter_mut().filter(|plate| plate.id == own.id).for_each(|plate| plate.settings = settings.clone());
        let wanted: Vec<Wanted> = groups
            .iter()
            .map(|group| Wanted {
                object: group.object.clone(),
                transform: group.transforms[0].clone(),
                colors: group.colors.clone(),
                count: group.transforms.len() as u32,
            })
            .collect();
        let placed = find_room(&tried, machines, &own.id, &wanted).map_err(JoinProblem::NoRoom)?;
        carried.moved_others = !placed.moves.is_empty();
        commands.extend(placed.moves);
        placed.transforms
    };
    for ((index, group), transforms) in groups.iter().enumerate().zip(transforms) {
        add_pieces(&plate(), (index, group), masters[index], transforms, &mut commands);
    }
    let masters: Vec<Group> = renamed(groups, &masters);
    commands.extend(units(other, &masters));
    commands.extend(feeders(own, &settings.palette, target, &used));
    Ok(Joined { commands, carried })
}

pub(crate) fn widened(volumes: Vec<Vec<String>>, old: usize, new: usize) -> Vec<Vec<String>> {
    if volumes.len() < old || volumes.iter().any(|row| row.len() != old) {
        return Vec::new();
    }
    let checked = |cell: &String| {
        let is_amount = cell.trim().parse::<f64>().is_ok_and(|amount| amount.is_finite() && amount >= 0.0);
        if is_amount { cell.clone() } else { String::new() }
    };
    let wide = |row: &Vec<String>| row.iter().map(checked).chain(std::iter::repeat_n(String::new(), new - old)).collect();
    volumes.iter().take(old).map(wide).chain(std::iter::repeat_n(vec![String::new(); new], new - old)).collect()
}

fn renamed(groups: Vec<Group>, masters: &[usize]) -> Vec<Group> {
    let named = groups.into_iter().zip(masters);
    named.map(|(group, master)| Group { object: Object { id: ObjectId(object_name(*master)), ..group.object }, ..group }).collect()
}

fn feeders(own: &Plate, palette: &[PaletteSlot], target: Option<&Target>, used: &std::collections::BTreeSet<SlotIndex>) -> Option<Command> {
    let most = target?.machine.places.len();
    let mut taken: Vec<u8> = own.settings.palette.iter().filter_map(|slot| slot.feeder_place).collect();
    let mut places = BTreeMap::new();
    for slot in (own.settings.palette.len()..palette.len()).map(|slot| SlotIndex(slot as u8)).filter(|slot| used.contains(slot)) {
        let free = (0..most as u8).find(|place| !taken.contains(place))?;
        taken.push(free);
        places.insert(slot, Some(free));
    }
    (!places.is_empty()).then(|| Command::SetFeederPlaces { plate: own.id.clone().into(), places })
}

fn as_plates(other: &Document, target: Option<&Target>, mut carried: Carried) -> Joined {
    let mut commands = vec![Command::AddProfiles { profiles: Vec::new() }];
    let mut profiles = BTreeMap::new();
    let plate_name = |index: usize| format!("joined plate {index}");
    let filled = |index: usize| !other.plates[index].placements.is_empty();
    for (index, plate) in other.plates.iter().enumerate().filter(|(index, _)| filled(*index)) {
        let slots = plate.settings.palette.iter().map(|slot| &slot.filament);
        for used in [&plate.settings.printer, &plate.settings.process].into_iter().chain(slots) {
            profiles.extend(other.profiles.get(&used.profile).map(|profile| (used.profile.clone(), profile.clone())));
        }
        carried.plates_added += 1;
        carried.colors_added += plate.settings.palette.len();
        let machine = plate.machine.clone().or_else(|| target.filter(|_| !carried.kept_other_printer).map(|target| target.machine.id.clone()));
        commands.push(Command::AddPlate {
            name: Some(plate_name(index)),
            at: None,
            label: plate.label.clone(),
            machine,
            settings: Box::new(plate.settings.clone()),
        });
    }
    commands[0] = Command::AddProfiles { profiles: profiles.into_iter().collect() };
    let groups = gather(other, |_, _| {}, |_, slot| slot);
    let masters = masters(&groups);
    add_objects(&groups, &masters, &mut commands);
    for (index, group) in groups.iter().enumerate() {
        add_pieces(&Named::New(plate_name(group.plate)), (index, group), masters[index], group.transforms.clone(), &mut commands);
    }
    commands.extend(units(other, &renamed(groups, &masters)));
    Joined { commands, carried }
}
