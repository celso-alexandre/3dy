use std::collections::BTreeMap;

use serde_json::{Value, json};
use slicer_editor::{Command, EditError, ErrorKind, Fix, Item, Origin, Problem};
use slicer_model::{ColorId, SlotIndex};

use crate::aliases::Aliases;
use crate::answer::{Answer, fields};
use crate::text::fail;

const MOST_LISTED: usize = 8;

pub fn slot_number(slot: SlotIndex) -> usize {
    usize::from(slot.0) + 1
}

pub fn author(origin: Origin) -> &'static str {
    match origin {
        Origin::Person => "person",
        Origin::Claude => "claude",
    }
}

pub fn item_name(item: &Item, aliases: &mut Aliases) -> String {
    let mut of = |plate, what: &str| format!("{} {what}", aliases.plate(plate));
    match item {
        Item::PlateOrder => "plate order".into(),
        Item::Shelf => "unused filaments".into(),
        Item::Unplaced => "pieces outside plates".into(),
        Item::Profile(_) => "profile".into(),
        Item::Label(plate) => of(plate, "label"),
        Item::Accepted(plate) => of(plate, "accepted warnings"),
        Item::Machine(plate) => of(plate, "machine"),
        Item::Settings(plate) => of(plate, "settings"),
        Item::Palette(plate) => of(plate, "colors"),
        Item::Purge(plate) => of(plate, "purge"),
        Item::Pieces(plate) => of(plate, "pieces"),
        Item::PieceColors(piece) => format!("{} colors", aliases.piece(piece)),
        other => aliases.name(other),
    }
}

fn item_names<'a>(items: impl IntoIterator<Item = &'a Item>, aliases: &mut Aliases) -> Value {
    json!(items.into_iter().take(MOST_LISTED).map(|item| item_name(item, aliases)).collect::<Vec<_>>())
}

fn merges(into: &BTreeMap<SlotIndex, SlotIndex>) -> Value {
    let pairs = into.iter().map(|(from, to)| (slot_number(*from).to_string(), json!(slot_number(*to))));
    Value::Object(pairs.collect())
}

fn fixes(fixes: &[Fix], aliases: &mut Aliases) -> Value {
    let mut machines = Vec::new();
    let mut entries: Vec<(&'static str, Value)> = Vec::new();
    for fix in fixes {
        match fix {
            Fix::Run(commands) | Fix::Append(commands) | Fix::Replace(commands) => match commands.first() {
                Some(Command::SetMachine { machine: Some(machine), .. }) => machines.push(machine.0.clone()),
                Some(Command::MergeColors { into, .. }) => entries.push(("merge_colors", merges(into))),
                Some(Command::RemoveUnusedColors { .. }) => {
                    entries.push(("plate", json!({"remove_unused_colors": true})))
                }
                Some(Command::MatchShapes { .. }) => entries.push(("shape", json!("like one copy, or separate"))),
                _ => {}
            },
            Fix::UseItem(items) => entries.push(("valid", item_names(items, aliases))),
            Fix::UseSetting(keys) => entries.push(("closest", json!(keys))),
            Fix::UseMachine(known) => machines.extend(known.iter().map(|machine| machine.0.clone())),
            Fix::ReplaceColorWith { slots, .. } => {
                entries.push(("replace_with", json!(slots.iter().map(|slot| slot_number(*slot)).collect::<Vec<_>>())));
            }
            Fix::ReadAgain { since } => entries.push(("inspect", json!({"since_rev": since.0}))),
            Fix::Restore { revision } => entries.push(("restore", json!({"to_rev": revision.0}))),
            _ => {}
        }
    }
    if !machines.is_empty() {
        entries.push(("machines_that_fit", json!(machines)));
    }
    entries.dedup_by_key(|(name, _)| *name);
    fields(entries)
}

fn colors(colors: &[ColorId]) -> Value {
    json!(colors.iter().map(|color| color.0).collect::<Vec<_>>())
}

pub fn edit_error(error: &EditError, operation: Option<usize>, aliases: &mut Aliases) -> Answer {
    let answer = match &*error.kind {
        ErrorKind::NotFound { item } => fail!("not_found.item", item = item_name(item, aliases)),
        ErrorKind::UnknownName { name, .. } => fail!("not_found.item", item = name),
        ErrorKind::NameTaken { name } => fail!("name_taken", name = name),
        ErrorKind::WrongName { name, .. } => fail!("wrong_item", item = name),
        ErrorKind::LastPlate { .. } => fail!("last_plate"),
        ErrorKind::LastPart { .. } => fail!("last_part"),
        ErrorKind::NoSuchSlot { plate, slot, colors } => {
            fail!("no_such_color", color = slot_number(*slot), plate = aliases.plate(plate), count = colors)
        }
        ErrorKind::ColorInUse { slot, .. } => fail!("color_in_use", color = slot_number(*slot)),
        ErrorKind::TooManyPaletteColors { maximum, .. } => fail!("too_many_palette_colors", maximum = maximum),
        ErrorKind::TooManyColors { plate, machine, colors, places } => {
            fail!("too_many_colors", plate = aliases.plate(plate), count = colors, machine = machine.0, places = places)
        }
        ErrorKind::UnknownMachine { machine, .. } => fail!("unknown_machine", machine = machine.0),
        ErrorKind::UnknownSetting { key } => fail!("unknown_setting", key = key),
        ErrorKind::WrongSettingShape { key } => fail!("wrong_setting_shape", key = key),
        ErrorKind::UnmappedColors { colors: missing, .. } | ErrorKind::NoMatchingColor { colors: missing, .. } => {
            fail!("unmapped_colors").with("piece_colors", colors(missing))
        }
        ErrorKind::PositionsNeeded { .. } => fail!("positions_needed"),
        ErrorKind::WouldEmptyPlate { plate, .. } => fail!("would_empty_plate", plate = aliases.plate(plate)),
        ErrorKind::Stale { conflicts, .. } => {
            let changed = conflicts.iter().take(MOST_LISTED).map(|conflict| {
                json!({"item": item_name(&conflict.item, aliases), "rev": conflict.revision.0, "by": author(conflict.origin), "change": conflict.label})
            });
            let changed: Vec<Value> = changed.collect();
            fail!("stale").with("changed", changed)
        }
        ErrorKind::UnknownRevision { current, .. } => fail!("unknown_revision", current = current.0),
        ErrorKind::PersonBusy { items } => fail!("person_busy").with("items", item_names(items, aliases)),
        ErrorKind::ClaudePaused => fail!("claude_paused"),
        ErrorKind::NothingToUndo => fail!("nothing_to_undo"),
        ErrorKind::NothingToRedo => fail!("nothing_to_redo"),
        ErrorKind::ChangedSince { step, since } => {
            let since: Vec<Value> = since
                .iter()
                .take(MOST_LISTED)
                .map(|step| json!({"rev": step.revision.0, "by": author(step.origin), "change": step.label}))
                .collect();
            fail!("changed_since", label = step.label).with("since", since)
        }
        ErrorKind::UndoneByPerson { step } => fail!("undone_by_person", label = step.label),
        other => fail!("edit_refused").with("code", other.code()),
    };
    let answer = answer.with("fix", fixes(&error.fixes, aliases));
    match operation {
        Some(operation) => answer.with("op", operation),
        None => answer,
    }
}

pub fn problem(problem: &Problem, known_fixes: &[Fix], aliases: &mut Aliases) -> Value {
    let slots = |slots: &[SlotIndex]| json!(slots.iter().map(|slot| slot_number(*slot)).collect::<Vec<_>>());
    let details: Vec<(&'static str, Value)> = match problem {
        Problem::TooManyColors { plate, machine, colors, places } => vec![
            ("plate", json!(aliases.plate(plate))),
            ("machine", json!(machine.0)),
            ("colors", json!(colors)),
            ("places", json!(places)),
        ],
        Problem::UnusedColors { plate, slots: unused, .. } => {
            vec![("plate", json!(aliases.plate(plate))), ("colors", slots(unused))]
        }
        Problem::UnknownMachine { plate, machine } => {
            vec![("plate", json!(aliases.plate(plate))), ("machine", json!(machine.0))]
        }
        Problem::PrinterMismatch { plate, machine_model, profile_model, .. } => vec![
            ("plate", json!(aliases.plate(plate))),
            ("machine_model", json!(machine_model)),
            ("settings_made_for", json!(profile_model)),
        ],
        Problem::NoSuchPlace { plate, slot, .. } => {
            vec![("plate", json!(aliases.plate(plate))), ("color", json!(slot_number(*slot)))]
        }
        Problem::PlaceShared { plate, slots: shared, .. } => {
            vec![("plate", json!(aliases.plate(plate))), ("colors", slots(shared))]
        }
        Problem::PurgeIncomplete { plate } => vec![("plate", json!(aliases.plate(plate)))],
        Problem::UnmappedColors { piece, colors: missing } => {
            vec![("piece", json!(aliases.piece(piece))), ("piece_colors", colors(missing))]
        }
        Problem::BrokenReference { from, missing } => {
            vec![("from", json!(item_name(from, aliases))), ("missing", json!(item_name(missing, aliases)))]
        }
        Problem::CopiesDiffer { object, groups } => {
            let firsts: Vec<String> =
                groups.iter().filter_map(|group| group.first()).map(|piece| aliases.piece(piece)).collect();
            vec![("piece", json!(aliases.object(object))), ("different_copies", json!(firsts))]
        }
        Problem::IncompleteUnits { unit, count, complete, missing } => {
            let missing: Vec<Value> = missing
                .iter()
                .map(|missing| json!({"piece": aliases.object(&missing.object), "copies": missing.placements}))
                .collect();
            vec![
                ("unit", json!(aliases.unit(unit))),
                ("count", json!(count)),
                ("complete", json!(complete)),
                ("missing", json!(missing)),
            ]
        }
    };
    let fix = fixes(known_fixes, aliases);
    fields(std::iter::once(("problem", json!(problem.code()))).chain(details).chain([("fix", fix)]))
}
