use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use glam::{DMat3, DVec3};
use slicer_editor::{
    Batch, Command, Editor, ErrorKind, Fix, MemberPositions, MissingPlacements, Origin, Problem, Section, SlotChange, UnitTarget, unit_report,
};
use slicer_mcp::{Measures, PrinterChange};
use slicer_model::{Color, ColorId, Document, Machine, ObjectId, PaletteSlot, PartPaint, Placement, PlateId, SlotIndex, Transform, Unit};

use slicer_profiles::Printer;

use crate::color::Rgb;
use slicer_view::scene::{PlateView, rgb};

const HIGHEST_COLOR: u8 = 96;

fn slot_index(slot: usize) -> SlotIndex {
    SlotIndex(u8::try_from(slot).unwrap_or(u8::MAX))
}

fn placements(document: &Document) -> impl Iterator<Item = (Option<usize>, &Placement)> {
    let placed = document.plates.iter().enumerate().flat_map(|(at, plate)| plate.placements.iter().map(move |placement| (Some(at), placement)));
    placed.chain(document.unplaced.iter().map(|placement| (None, placement)))
}

pub fn visible_region(view: &PlateView, piece: usize, region: u32) -> Vec<u32> {
    let piece = &view.pieces[piece];
    let slots: Vec<u32> = (0..piece.shape.colors.0.len() as u32).map(|at| piece.slot(at).map_or(u32::MAX, |slot| slot as u32)).collect();
    let mut regions = piece.shape.geometry.regions.connected(&slots, region);
    regions.sort_unstable();
    regions
}

pub fn paint_region(document: &Document, plate: usize, view: &PlateView, piece: usize, regions: &[u32], slot: usize) -> Option<Vec<Command>> {
    let chosen = &view.pieces[piece];
    let object = document.objects.get(&chosen.object)?;
    let part = object.parts.get(chosen.part)?;
    let placement = document.plates.get(plate)?.placements.get(chosen.item)?;
    let colors = &chosen.shape.colors.0;
    let inside: BTreeSet<u32> = regions.iter().copied().collect();
    let touched: BTreeSet<u32> = regions.iter().map(|region| colors[*region as usize]).collect();
    let stays_elsewhere = |color: u32| {
        view.pieces.iter().filter(|other| other.item == chosen.item).any(|other| {
            let same_part = other.part == chosen.part;
            other.shape.colors.0.iter().enumerate().any(|(at, own)| *own == color && !(same_part && inside.contains(&(at as u32))))
        })
    };
    let (partial, whole): (Vec<u32>, Vec<u32>) = touched.into_iter().partition(|color| stays_elsewhere(*color));
    let color_id = |color: u32| ColorId(color as u8);
    let mut commands = Vec::new();
    if !whole.is_empty() {
        let map = whole.iter().map(|color| (color_id(*color), slot_index(slot))).collect();
        commands.push(Command::SetColorMap { piece: placement.id.clone().into(), colors: map });
    }
    if partial.is_empty() {
        return Some(commands);
    }
    let known = placement.color_map.iter().find(|(color, used)| **used == slot_index(slot) && !partial.contains(&u32::from(color.0)));
    let target = match known.map(|(color, _)| *color).or_else(|| whole.first().map(|color| color_id(*color))) {
        Some(color) => color,
        None => {
            let highest = colors.iter().map(|color| *color as u8).max().unwrap_or(0);
            let wanted = view.rolls.get(slot).map(|roll| roll.color);
            let (new, mapped) = new_color(document, plate, &object.id, slot, wanted, highest, color_id(partial[0]))?;
            commands.extend(mapped);
            new
        }
    };
    let repainted: Vec<u32> = regions.iter().copied().filter(|region| partial.contains(&colors[*region as usize])).collect();
    let color = chosen.shape.geometry.repaint(&part.mesh, &part.paint.color, &repainted, target.0);
    let paint = PartPaint { color, ..PartPaint::clone(&part.paint) };
    let printed = colors.iter().enumerate().filter(|(region, _)| repainted.binary_search(&(*region as u32)).is_err());
    let colors = printed.map(|(_, color)| color_id(*color)).chain([target]).collect();
    commands.push(Command::ApplyPaint { object: object.id.clone().into(), part: part.id.clone().into(), paint: Arc::new(paint), colors });
    Some(commands)
}

fn new_color(document: &Document, plate: usize, object: &ObjectId, slot: usize, wanted: Option<Rgb>, highest: u8, instead: ColorId) -> Option<(ColorId, Vec<Command>)> {
    let own = || placements(document).filter(|(_, other)| other.object == *object);
    let highest = own().flat_map(|(_, other)| other.color_map.keys()).map(|color| color.0).chain([highest]).max()?;
    let new = ColorId(highest.checked_add(1).filter(|color| *color <= HIGHEST_COLOR)?);
    let mut commands = Vec::new();
    let mut mapped_plates = BTreeSet::new();
    for (at, other) in own() {
        if at.is_some() && !mapped_plates.insert(at) {
            continue;
        }
        let palette = at.map_or(&document.shelf[..], |at| &document.plates[at].settings.palette[..]);
        let alike = palette.iter().position(|filament| Some(rgb(filament.color)) == wanted).map(slot_index);
        let before = other.color_map.get(&instead).copied();
        let own = if at == Some(plate) { Some(slot_index(slot)) } else { alike.or(before) }?;
        commands.push(Command::SetColorMap { piece: other.id.clone().into(), colors: BTreeMap::from([(new, own)]) });
    }
    Some((new, commands))
}

pub fn color_for(document: &Document, plate: usize, piece: &Placement, slot: usize, highest: u8, instead: ColorId) -> Option<(ColorId, Vec<Command>)> {
    if let Some((known, _)) = piece.color_map.iter().find(|(color, used)| color.0 != 0 && **used == slot_index(slot)) {
        return Some((*known, Vec::new()));
    }
    let wanted = document.plates.get(plate)?.settings.palette.get(slot).map(|filament| rgb(filament.color));
    new_color(document, plate, &piece.object, slot, wanted, highest, instead)
}

pub fn recolor_rest(document: &Document, plate: usize, from: usize, to: usize) -> Vec<Command> {
    let mut done: BTreeSet<&ObjectId> = BTreeSet::new();
    let placements = document.plates[plate].placements.iter().filter(|placement| done.insert(&placement.object));
    placements
        .filter_map(|placement| {
            let same = placement.color_map.iter().filter(|(_, slot)| **slot == slot_index(from));
            let colors: BTreeMap<ColorId, SlotIndex> = same.map(|(color, _)| (*color, slot_index(to))).collect();
            (!colors.is_empty()).then(|| Command::SetColorMap { piece: placement.id.clone().into(), colors })
        })
        .collect()
}

fn opaque([red, green, blue]: Rgb) -> Color {
    Color { red, green, blue, alpha: 255 }
}

pub fn change_roll(view: &PlateView, slot: usize, color: Rgb) -> Command {
    let change = SlotChange { color: Some(opaque(color)), name: Some(String::new()), filament: None };
    Command::ChangeColor { plate: view.id.clone().into(), slot: slot_index(slot), change }
}

pub fn add_roll(document: &Document, plate: usize, view: &PlateView, place: usize, color: Rgb) -> Option<Command> {
    let palette = &document.plates[plate].settings.palette;
    let plain = view.rolls.iter().position(|roll| slicer_mcp::material(&roll.kind) == "PLA");
    let filament = palette.get(plain.unwrap_or(0))?.filament.clone();
    let slot = PaletteSlot { color: opaque(color), name: String::new(), feeder_place: u8::try_from(place).ok(), filament };
    Some(Command::AddColor { plate: view.id.clone().into(), slot })
}

pub fn remove_roll(view: &PlateView, slot: usize) -> Command {
    Command::RemoveColor { plate: view.id.clone().into(), slot: slot_index(slot), replacement: None }
}

fn moved(transform: &Transform, shift: DVec3) -> Transform {
    let mut moved = transform.clone();
    for (axis, value) in shift.to_array().into_iter().enumerate() {
        moved.0[9 + axis] += value;
    }
    moved
}

pub fn move_item(document: &Document, plate: usize, item: usize, shift: DVec3) -> Command {
    let placement = &document.plates[plate].placements[item];
    Command::SetTransforms { transforms: vec![(placement.id.clone().into(), moved(&placement.transform, shift))] }
}

pub fn resize(document: &Document, plate: usize, item: usize, factor: f64) -> Command {
    let placement = &document.plates[plate].placements[item];
    let change = DMat3::from_diagonal(DVec3::splat(factor)).to_cols_array();
    Command::Reshape { object: placement.object.clone().into(), change }
}

pub fn resize_object(object: &ObjectId, factor: f64) -> Command {
    Command::Reshape { object: object.clone().into(), change: DMat3::from_diagonal(DVec3::splat(factor)).to_cols_array() }
}

pub fn copy_to_plate(document: &Document, views: &[PlateView], from: usize, item: usize, to: usize, object: &ObjectId) -> Vec<Command> {
    let (Some(source), Some(target), Some(view)) = (document.plates.get(from), document.plates.get(to), views.get(to)) else { return Vec::new() };
    let Some(placement) = source.placements.get(item) else { return Vec::new() };
    let mut commands = Vec::new();
    let mut palette = target.settings.palette.clone();
    let mut colors = BTreeMap::new();
    for (color, slot) in &placement.color_map {
        let Some(wanted) = source.settings.palette.get(usize::from(slot.0)) else { continue };
        let known = palette.iter().position(|own| own.color == wanted.color && own.filament == wanted.filament);
        let at = known.unwrap_or_else(|| {
            let slot = PaletteSlot { feeder_place: None, ..wanted.clone() };
            commands.push(Command::AddColor { plate: target.id.clone().into(), slot: slot.clone() });
            palette.push(slot);
            palette.len() - 1
        });
        colors.insert(*color, slot_index(at));
    }
    let center = views.get(from).and_then(|view| view.item_bounds(item)).map_or(DVec3::ZERO, |bounds| bounds.center());
    let shift = DVec3::new(view.bed[0] / 2.0 - center.x, view.bed[1] / 2.0 - center.y, 0.0);
    commands.push(Command::AddPiece { name: None, plate: Some(target.id.clone().into()), object: object.clone().into(), transform: moved(&placement.transform, shift), color_map: colors });
    commands
}

pub struct Merge {
    pub into: BTreeMap<SlotIndex, SlotIndex>,
    pub commands: Vec<Command>,
    pub change: PrinterChange,
}

pub fn merge_for_printer(editor: &Editor, plate: &PlateId, machine: &Machine, machines: &[Machine]) -> Option<Merge> {
    let document = editor.document();
    let colors = document.plates.iter().find(|own| own.id == *plate)?.settings.palette.len();
    let problem = Problem::TooManyColors { plate: plate.clone(), machine: machine.id.clone(), colors, places: machine.places.len() };
    let command = problem.fixes(document, machines).into_iter().find_map(|fix| match fix {
        Fix::Run(commands) => commands.into_iter().find(|command| matches!(command, Command::MergeColors { .. })),
        _ => None,
    })?;
    let Command::MergeColors { into, .. } = &command else { return None };
    let into = into.clone();
    let merged = editor.dry_run(&Batch::new(Origin::Person, "", vec![command.clone()])).ok()?.document;
    let change = slicer_mcp::printer_change(&merged, plate, &machine.id, machines, slicer_mcp::printer_catalog().ok(), &mut Measures::default()).ok()?;
    let commands = std::iter::once(command).chain(change.commands.iter().cloned()).collect();
    Some(Merge { into, commands, change })
}

pub fn calculate_purge(document: &Document, plate: usize) -> Option<Command> {
    let plate = document.plates.get(plate)?;
    let mut settings = plate.settings.clone();
    slicer_threemf::fill_blank_purge(&mut settings, &document.profiles);
    let change = slicer_editor::PurgeChange { volumes: Some(settings.purge.volumes), ..Default::default() };
    Some(Command::SetPurge { plate: plate.id.clone().into(), change })
}

pub fn choose_step(document: &Document, plate: usize, printer: &Printer, step: usize) -> Option<Command> {
    let plate = document.plates.get(plate)?;
    let process = &plate.settings.process;
    let change = printer.step_change(step, document.profiles.get(&process.profile)?, &process.changes)?;
    Some(Command::ChangeSettings { plate: plate.id.clone().into(), section: Section::Process, set: change.set, reset: change.reset })
}

pub fn step_of(document: &Document, plate: usize, printer: &Printer) -> Option<usize> {
    let process = &document.plates.get(plate)?.settings.process;
    printer.step_of(document.profiles.get(&process.profile)?, &process.changes)
}

pub fn unit_count(document: &Document, object: &ObjectId) -> usize {
    unit_of(document, object).map_or(1, |unit| unit.count as usize)
}

type Room = (Vec<Command>, Vec<MemberPositions>);

fn make_room(document: &Document, missing: &[MissingPlacements]) -> Option<Room> {
    slicer_layout::make_room(document, &slicer_mcp::default_machines(), missing, None, 0.0).ok()
}

fn with_room(editor: &Editor, before: &[Command], last: impl Fn(Vec<MemberPositions>) -> Command) -> Option<Vec<Command>> {
    let batch = |commands: Vec<Command>, positions| [before, &commands, &[last(positions)]].concat();
    let bare = batch(Vec::new(), Vec::new());
    match editor.dry_run(&Batch::new(Origin::Person, "", bare.clone())) {
        Ok(_) => Some(bare),
        Err(error) => match *error.kind {
            ErrorKind::PositionsNeeded { missing, .. } => {
                let (commands, positions) = make_room(editor.document(), &missing)?;
                Some(batch(commands, positions))
            }
            _ => None,
        },
    }
}

fn unit_commands(editor: &Editor, object: &ObjectId, count: usize, before: &[Command]) -> Option<Vec<Command>> {
    let count = NonZeroU32::new(u32::try_from(count).ok()?)?;
    let unit = || UnitTarget::OfObject(object.clone().into());
    with_room(editor, before, |positions| Command::SetUnitCount { name: None, unit: unit(), count, positions })
}

pub fn set_units(editor: &Editor, _: &[PlateView], object: &ObjectId, wanted: usize) -> (Option<Vec<Command>>, usize) {
    most_that_fit(unit_count(editor.document(), object), wanted, |count| unit_commands(editor, object, count, &[]))
}

pub fn count_on_plate(document: &Document, object: &ObjectId, plate: &PlateId) -> usize {
    slicer_editor::units_on_plate(document, object, plate).max(1) as usize
}

pub fn set_units_on_plate(editor: &Editor, object: &ObjectId, plate: &PlateId, wanted: usize) -> (Option<Vec<Command>>, usize) {
    let commands = |count: usize| {
        let count = NonZeroU32::new(u32::try_from(count).ok()?)?;
        let unit = || UnitTarget::OfObject(object.clone().into());
        with_room(editor, &[], |positions| Command::SetPlateUnitCount { name: None, unit: unit(), plate: plate.clone().into(), count, positions })
    };
    most_that_fit(count_on_plate(editor.document(), object, plate), wanted, commands)
}

fn most_that_fit(current: usize, wanted: usize, commands: impl Fn(usize) -> Option<Vec<Command>>) -> (Option<Vec<Command>>, usize) {
    if let Some(commands) = commands(wanted) {
        return (Some(commands), wanted);
    }
    let (mut low, mut high, mut best) = (current, wanted, None);
    while high.saturating_sub(low) > 1 {
        let middle = low.midpoint(high);
        match commands(middle) {
            Some(commands) => (low, best) = (middle, Some(commands)),
            None => high = middle,
        }
    }
    (best, low)
}

pub fn unit_of<'a>(document: &'a Document, object: &ObjectId) -> Option<&'a Unit> {
    document.units.values().find(|unit| unit.members.iter().any(|member| member.object == *object))
}

pub fn members(document: &Document, object: &ObjectId) -> Vec<(ObjectId, usize)> {
    let members = unit_of(document, object).map(|unit| unit.members.iter().map(|member| (member.object.clone(), member.quantity.get() as usize)).collect());
    members.unwrap_or_else(|| vec![(object.clone(), 1)])
}

fn set_quantity(object: &ObjectId, quantity: usize) -> Option<Command> {
    let quantity = NonZeroU32::new(u32::try_from(quantity).ok()?)?;
    Some(Command::SetMemberQuantity { object: object.clone().into(), quantity })
}

pub fn change_quantity(editor: &Editor, _: &[PlateView], object: &ObjectId, quantity: usize) -> Option<Vec<Command>> {
    let document = editor.document();
    let change = set_quantity(object, quantity)?;
    if members(document, object).len() == 1 {
        return Some(vec![change]);
    }
    unit_commands(editor, object, unit_count(document, object), &[change])
}

pub fn complete_units(editor: &Editor, _: &[PlateView], object: &ObjectId) -> Option<Vec<Command>> {
    unit_commands(editor, object, unit_count(editor.document(), object), &[])
}

pub fn join(editor: &Editor, _: &[PlateView], into: &ObjectId, other: &ObjectId) -> Option<Vec<Command>> {
    let document = editor.document();
    let (own, theirs) = (unit_count(document, into).max(1), unit_count(document, other).max(1));
    let count = own.min(theirs);
    let mut before = Vec::new();
    if own.max(theirs).is_multiple_of(count) {
        for (object, times) in [(into, own / count), (other, theirs / count)] {
            if times > 1 {
                before.extend(members(document, object).iter().filter_map(|(member, quantity)| set_quantity(member, quantity * times)));
            }
        }
    }
    let target = |object: &ObjectId| UnitTarget::OfObject(object.clone().into());
    with_room(editor, &before, |positions| Command::JoinUnits { into: target(into), units: vec![target(other)], positions })
}

pub fn leave(object: &ObjectId) -> Command {
    Command::LeaveUnit { name: None, object: object.clone().into() }
}

pub fn missing_pieces(document: &Document, object: &ObjectId) -> usize {
    let reports = unit_report(document);
    let own = reports.iter().find(|report| report.members.iter().any(|member| member.object == *object));
    own.map_or(0, |report| report.members.iter().map(|member| member.missing as usize).sum())
}

#[cfg(test)]
pub mod tests;
