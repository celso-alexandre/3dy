use std::collections::BTreeSet;

use serde_json::{Map, Value, json};
use slicer_editor::{Item, Revision, StepSummary, UnitReport, unit_report, unused_colors};
use slicer_model::{Document, Machine, Object, ObjectId, PaletteSlot, PartKind, Placement, Plate, SlotIndex};

use super::compile::Compiler;
use super::settings::{Asked, color_text, material};
use super::space::{describe, size, troubles};
use super::{round, text, texts, whole};
use crate::aliases::Aliases;
use crate::answer::{Answer, fields};
use crate::bounds::{Measures, linear};
use crate::messages::{author, item_name, problem, slot_number};
use crate::prices::amount;
use crate::text::fail;
use crate::mine::my_machines;
use crate::workspace::Workspace;

const MOST_PROBLEMS: usize = 20;
const MOST_PIECES: usize = 60;
const MOST_CHANGES: usize = 40;
const MOST_STEPS: usize = 20;
const MOST_UNITS: usize = 40;
const MOST_PLATES: usize = 40;
const LONGEST_NAME: usize = 60;

pub fn short(text: &str) -> String {
    let clean: String = text.chars().map(|letter| if letter.is_control() { ' ' } else { letter }).collect();
    if clean.chars().count() <= LONGEST_NAME {
        return clean;
    }
    clean.chars().take(LONGEST_NAME - 3).chain("...".chars()).collect()
}

fn more(count: usize, most: usize) -> Value {
    if count > most { json!(count - most) } else { Value::Null }
}

fn numbered_colors(document: &Document, plate: &Plate) -> Vec<Value> {
    let unused = unused_colors(document, plate);
    let machines = my_machines();
    let machine = plate.machine.as_ref().and_then(|id| machines.iter().find(|machine| machine.id == *id));
    let places = machine.map_or_else(Vec::new, |machine| slicer_project::roll_places(document, plate, machine.places.len()));
    let describe = |(index, slot): (usize, &PaletteSlot)| {
        let index = SlotIndex(u8::try_from(index).unwrap_or(u8::MAX));
        let texts = [
            slot_number(index).to_string(),
            color_text(slot.color),
            material(document, slot),
            short(slot.name.split(" @").next().unwrap_or_default()),
        ];
        let mut text = texts.into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join(" ");
        if unused.contains(&index) {
            text.push_str(" (unused)");
        } else if let Some(place) = places.iter().position(|slot| *slot == Some(index)).filter(|place| *place != usize::from(index.0)) {
            text.push_str(&format!(" (printed from roll place {})", place + 1));
        }
        json!(text)
    };
    plate.settings.palette.iter().enumerate().map(describe).collect()
}

fn made_for(document: &Document, plate: &Plate) -> Value {
    match slicer_editor::effective(&document.profiles, &plate.settings.printer, "printer_model") {
        Some(slicer_model::SettingValue::One(model)) if !model.is_empty() => json!(short(model)),
        _ => json!("no printer"),
    }
}

pub fn plate(document: &Document, plate: &Plate, measures: &mut Measures, aliases: &mut Aliases) -> Value {
    let mut counts: Vec<(&Placement, usize)> = Vec::new();
    for placement in &plate.placements {
        match counts.iter_mut().find(|(known, _)| known.object == placement.object) {
            Some((_, count)) => *count += 1,
            None => counts.push((placement, 1)),
        }
    }
    let mut pieces = Map::new();
    for (placement, count) in counts.iter().take(MOST_UNITS) {
        let object = document.objects.get(&placement.object);
        let bounds = object.and_then(|object| measures.object(object, &linear(&placement.transform)));
        let size = bounds.map_or(Value::Null, |bounds| size(&bounds));
        pieces.insert(aliases.object(&placement.object), json!({"copies": count, "size_mm": size}));
    }
    fields([
        ("id", json!(aliases.plate(&plate.id))),
        ("label", json!(short(&plate.label))),
        ("machine", json!(plate.machine.as_ref().map(|machine| &machine.0))),
        ("settings_made_for", if plate.machine.is_none() { made_for(document, plate) } else { Value::Null }),
        ("colors", json!(numbered_colors(document, plate))),
        ("pieces", Value::Object(pieces)),
        ("more_pieces", more(counts.len(), MOST_UNITS)),
    ])
}

pub fn units(document: &Document, aliases: &mut Aliases) -> Vec<Value> {
    let mut describe = |report: &UnitReport| {
        let mut members = Vec::new();
        for member in &report.members {
            let name = document.objects.get(&member.object).map(|object| short(&object.name));
            let each = member.quantity.get();
            members.push(fields([
                ("id", json!(aliases.object(&member.object))),
                ("name", json!(name)),
                ("each", if each > 1 { json!(each) } else { Value::Null }),
                ("loose", if member.loose > 0 { json!(member.loose) } else { Value::Null }),
            ]));
        }
        let is_full = document.units.get(&report.unit).is_some_and(|unit| unit.full.is_some());
        let full = if is_full { json!(true) } else { Value::Null };
        fields([("id", json!(aliases.unit(&report.unit))), ("count", json!(report.count)), ("stays_full", full), ("pieces", json!(members))])
    };
    unit_report(document).iter().take(MOST_UNITS).map(&mut describe).collect()
}

fn problems(workspace: &mut Workspace, position: usize) -> Vec<Value> {
    let Workspace { tabs, machines, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let mut aliases = std::mem::take(&mut tab.aliases);
    let known = tab.editor.problems().iter();
    let mut found: Vec<Value> = known.map(|found| problem(found, &tab.editor.fixes(found), &mut aliases)).collect();
    let document = tab.editor.document();
    for plate in &document.plates {
        let troubles = troubles(document, machines, measures, plate);
        let name = aliases.plate(&plate.id);
        found.extend(describe(&troubles, &name, &mut aliases));
    }
    let mut without: Vec<(Vec<&String>, Vec<String>)> = Vec::new();
    for plate in document.plates.iter().filter(|plate| plate.machine.is_none()) {
        let used: BTreeSet<_> = plate.placements.iter().flat_map(|placement| placement.color_map.values()).collect();
        let fitting = machines.iter().filter(|machine| machine.places.len() >= used.len());
        let fitting: Vec<&String> = fitting.map(|machine| &machine.id.0).collect();
        let name = aliases.plate(&plate.id);
        match without.iter_mut().find(|(known, _)| *known == fitting) {
            Some((_, plates)) => plates.push(name),
            None => without.push((fitting, vec![name])),
        }
    }
    found.extend(without.into_iter().map(
        |(fitting, plates)| json!({"problem": "no_machine_chosen", "plates": plates, "machines_that_fit": fitting}),
    ));
    tab.aliases = aliases;
    found.truncate(MOST_PROBLEMS);
    found
}

pub fn summary(workspace: &mut Workspace, position: usize) -> Value {
    let problems = problems(workspace, position);
    let others = workspace.tabs.iter().enumerate().filter(|(index, _)| *index != position);
    let others = others.map(|(_, tab)| {
        fields([("doc", json!(tab.id)), ("file", json!(tab.file_name())), ("unsaved", json!(tab.is_unsaved()))])
    });
    let others: Vec<Value> = others.collect();
    let sees = workspace.person_sees(&workspace.tabs[position].id);
    let stopped = if workspace.is_taken_over { json!(true) } else { Value::Null };
    let tab = &workspace.tabs[position];
    let minutes = |plate: &Plate| workspace.fresh_slice(tab, &plate.id).map(|slice| slice.seconds.div_ceil(60));
    let minutes: Vec<Option<u64>> = tab.editor.document().plates.iter().take(MOST_PLATES).map(minutes).collect();
    let Workspace { tabs, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let mut aliases = std::mem::take(&mut tab.aliases);
    let document = tab.editor.document();
    let units = units(document, &mut aliases);
    let shown = document.plates.iter().take(MOST_PLATES);
    let mut told = |(own, minutes): (&Plate, Option<u64>)| {
        let mut plate = plate(document, own, measures, &mut aliases);
        if let Some(minutes) = minutes {
            plate["plate_minutes"] = json!(minutes);
        }
        plate
    };
    let plates: Vec<Value> = shown.zip(minutes).map(&mut told).collect();
    let selected: Vec<String> = tab.selected.iter().map(|item| item_name(item, &mut aliases)).collect();
    let notices = super::files::notices(&tab.notices, &tab.warnings, &mut aliases);
    let summary = fields([
        ("doc", json!(tab.id)),
        ("file", json!(tab.file_name())),
        ("rev", json!(tab.editor.revision().0)),
        ("unsaved", json!(tab.is_unsaved())),
        ("person_sees_it", sees),
        ("person_took_over", stopped),
        ("claude_paused", if tab.editor.is_claude_paused() { json!(true) } else { Value::Null }),
        ("selected", json!(selected)),
        ("units", json!(units)),
        ("more_units", more(document.units.len(), MOST_UNITS)),
        ("plates", json!(plates)),
        ("more_plates", more(document.plates.len(), MOST_PLATES)),
        ("outside_plates", more(document.unplaced.len(), 0)),
        ("problems", json!(problems)),
        ("notices", json!(notices)),
        ("other_tabs", json!(others)),
    ]);
    tab.aliases = aliases;
    summary
}

fn part_list(object: &Object, aliases: &mut Aliases) -> Vec<Value> {
    let parts = object.parts.iter().take(MOST_PIECES).map(|part| {
        let kind = match &part.kind {
            PartKind::Normal => Value::Null,
            PartKind::Negative => json!("negative"),
            PartKind::Modifier => json!("modifier"),
            PartKind::SupportBlocker => json!("support_blocker"),
            PartKind::SupportEnforcer => json!("support_enforcer"),
            PartKind::Unknown(kind) => json!(short(kind)),
        };
        fields([
            ("id", json!(aliases.part(&object.id, &part.id))),
            ("name", json!(short(&part.name))),
            ("kind", kind),
            ("exceptions", more(part.overrides.len(), 0)),
        ])
    });
    parts.collect()
}

fn piece(object: &Object, placed: &[(&Plate, &Placement)], measures: &mut Measures, aliases: &mut Aliases) -> Value {
    let mut copies = Vec::new();
    for (plate, placement) in placed.iter().take(MOST_PIECES) {
        let center = measures.piece(object, placement).map(|bounds| bounds.center());
        copies.push(fields([
            ("id", json!(aliases.piece(&placement.id))),
            ("plate", json!(aliases.plate(&plate.id))),
            ("center_mm", json!(center.map(|center| [round(center[0]), round(center[1])]))),
            ("printable", if placement.printable { Value::Null } else { json!(false) }),
        ]));
    }
    let bounds = placed.first().and_then(|(_, placement)| measures.object(object, &linear(&placement.transform)));
    let triangles: usize = object.parts.iter().map(|part| part.mesh.triangles.len()).sum();
    fields([
        ("id", json!(aliases.object(&object.id))),
        ("name", json!(short(&object.name))),
        ("size_mm", bounds.map_or(Value::Null, |bounds| size(&bounds))),
        ("triangles", json!(triangles)),
        ("parts", json!(part_list(object, aliases))),
        ("exceptions", more(object.overrides.len(), 0)),
        ("copies", json!(copies)),
        ("more_copies", more(placed.len(), MOST_PIECES)),
    ])
}

fn pieces(workspace: &mut Workspace, position: usize, only: Option<&Plate>) -> Vec<Value> {
    let Workspace { tabs, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let document = tab.editor.document();
    let mut described = Vec::new();
    for object in document.objects.values() {
        let plates = document.plates.iter().filter(|plate| only.is_none_or(|only| only.id == plate.id));
        let placed = plates.flat_map(|plate| plate.placements.iter().map(move |placement| (plate, placement)));
        let placed: Vec<(&Plate, &Placement)> = placed.filter(|(_, placement)| placement.object == object.id).collect();
        if described.len() < MOST_PIECES && (only.is_none() || !placed.is_empty()) {
            described.push(piece(object, &placed, measures, &mut tab.aliases));
        }
    }
    described
}

fn printers(workspace: &Workspace) -> Vec<Value> {
    let describe = |Machine { id, name, places, bed, .. }: &Machine| json!({"id": id.0, "name": name, "colors": places.len(), "places": places, "bed_mm": bed});
    workspace.machines.iter().map(describe).collect()
}

fn prices(workspace: &Workspace) -> Value {
    let normal = workspace.prices.all_normal().map(|(kind, price)| (kind.to_owned(), json!(amount(price))));
    let own = workspace.prices.all_own().map(|(kind, [red, green, blue], price)| {
        json!({"material": kind, "hex": format!("#{red:02X}{green:02X}{blue:02X}"), "per_kg": amount(price)})
    });
    json!({"currency": "$", "normal_per_kg": Value::Object(normal.collect()), "own_price": own.collect::<Vec<_>>()})
}

fn is_gone(document: &Document, item: &Item) -> bool {
    match item {
        Item::Plate(id) => document.plates.iter().all(|plate| plate.id != *id),
        Item::Object(id) => !document.objects.contains_key(id),
        Item::Unit(id) => !document.units.contains_key(id),
        Item::Piece(id) => {
            let mut placed = document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced);
            placed.all(|placement| placement.id != *id)
        }
        _ => false,
    }
}

fn changes(workspace: &mut Workspace, position: usize, since: u64) -> Result<Answer, Answer> {
    let tab = &mut workspace.tabs[position];
    let current = tab.editor.revision();
    if since > current.0 {
        return Err(fail!("unknown_revision", current = current.0));
    }
    let changes = tab.editor.changed_since(Revision(since));
    let mut described = Vec::new();
    for change in changes.iter().rev().take(MOST_CHANGES) {
        let is_gone = is_gone(tab.editor.document(), &change.item);
        described.push(fields([
            ("item", json!(item_name(&change.item, &mut tab.aliases))),
            ("rev", json!(change.revision.0)),
            ("by", json!(author(change.origin))),
            ("change", json!(short(&change.label))),
            ("removed", if is_gone { json!(true) } else { Value::Null }),
        ]));
    }
    Ok(Answer::new(json!({"rev": current.0, "changes": described})).with("more", more(changes.len(), MOST_CHANGES)))
}

fn history(workspace: &Workspace, position: usize) -> Value {
    let editor = &workspace.tabs[position].editor;
    let step =
        |step: StepSummary| json!({"rev": step.revision.0, "by": author(step.origin), "change": short(&step.label)});
    let done: Vec<Value> = editor.undo_steps().take(MOST_STEPS).map(step).collect();
    let undone: Vec<Value> = editor.redo_steps().take(MOST_STEPS).map(step).collect();
    json!({"done": done, "undone": undone})
}

fn settings(
    workspace: &mut Workspace,
    position: usize,
    only: Option<&Plate>,
    arguments: &Value,
) -> Result<Vec<Value>, Answer> {
    let query = text(arguments, "query").filter(|query| !query.trim().is_empty());
    let Workspace { tabs, machines, measures, knowledge, .. } = workspace;
    let tab = &mut tabs[position];
    let base = tab.editor.revision();
    let object: Option<ObjectId> = match text(arguments, "piece") {
        Some(piece) => Some(Compiler::new(tab, machines, measures, String::new(), base).one_object(piece)?),
        None => None,
    };
    let document = tab.editor.document();
    let object = object.as_ref().and_then(|object| document.objects.get(object));
    let color = whole(arguments, "color").and_then(|color| u8::try_from(color.checked_sub(1)?).ok()).map(SlotIndex);
    let asked = Asked { query, color, object };
    let shows = |plate: &&Plate| match (only, object) {
        (Some(only), _) => only.id == plate.id,
        (None, Some(object)) => plate.placements.iter().any(|placement| placement.object == object.id),
        (None, None) => true,
    };
    let most = if query.is_some() || object.is_some() { 1 } else { MOST_PLATES };
    let plates = document.plates.iter().filter(shows).take(most);
    Ok(plates.map(|plate| super::settings::describe(document, plate, knowledge, &mut tab.aliases, &asked)).collect())
}

fn prints(workspace: &Workspace, arguments: &Value) -> Result<Value, Answer> {
    let days = text(arguments, "days").map(|days| days.split_once("..").unwrap_or((days, days)));
    let is_wrong = |day: &str| !day.is_empty() && !crate::prints::is_day(day);
    if days.is_some_and(|(first, last)| is_wrong(first) || is_wrong(last)) {
        return Err(fail!("bad_arguments").with("where", "days").with("reason", "write YYYY-MM-DD, or first..last"));
    }
    let day = |day: &str| (!day.is_empty()).then(|| day.to_owned());
    let (since, until) = days.map_or((None, None), |(first, last)| (day(first), day(last)));
    let asked = crate::prints::Asked { query: text(arguments, "query").unwrap_or_default().to_owned(), since, until };
    let known = match workspace.prints.as_ref().map(crate::prints::PrintLog::read) {
        Some(Ok(known)) => known,
        None => Vec::new(),
        Some(Err(error)) => return Ok(json!({"unreadable": error.to_string()})),
    };
    Ok(crate::prints::report(&known, &asked))
}

pub fn inspect(workspace: &mut Workspace, arguments: &Value) -> Result<Answer, Answer> {
    let what = texts(arguments, "what");
    let has = |wanted: &str| what.iter().any(|what| what == wanted);
    let is_global = !what.is_empty() && what.iter().all(|what| matches!(what.as_str(), "printers" | "prices" | "prints"));
    let is_empty = workspace.tabs.is_empty() && arguments.get("doc").is_none();
    if is_global || is_empty {
        let mut answer = Answer::new(json!({}));
        if is_empty {
            answer = answer.with("open_files", 0);
        }
        if has("printers") || !is_global {
            answer = answer.with("printers", printers(workspace));
        }
        if has("prints") {
            answer = answer.with("prints", prints(workspace, arguments)?);
        }
        return Ok(if has("prices") { answer.with("prices", prices(workspace)) } else { answer });
    }
    let position = workspace.find_tab(arguments)?;
    if let Some(since) = arguments.get("since_rev").and_then(Value::as_u64) {
        return changes(workspace, position, since);
    }
    let tab = &workspace.tabs[position];
    let start = json!({"doc": tab.id, "rev": tab.editor.revision().0});
    let only: Option<Plate> = match text(arguments, "plate") {
        Some(name) => {
            let Some(Item::Plate(id)) = tab.aliases.item(name) else {
                return Err(fail!("not_found.item", item = short(name)));
            };
            let found = tab.editor.document().plates.iter().find(|plate| plate.id == *id);
            Some(found.cloned().ok_or_else(|| fail!("not_found.item", item = short(name)))?)
        }
        None => None,
    };
    let has_summary = what.is_empty() || has("summary");
    let mut answer = match &only {
        Some(only) if has_summary => {
            let Workspace { tabs, measures, .. } = &mut *workspace;
            let tab = &mut tabs[position];
            let described = plate(tab.editor.document(), only, measures, &mut tab.aliases);
            Answer::new(start).with("plate", described)
        }
        None if has_summary => Answer::new(summary(workspace, position)),
        _ => Answer::new(start),
    };
    for section in &what {
        answer = match section.as_str() {
            "pieces" => answer.with("piece_details", pieces(workspace, position, only.as_ref())),
            "settings" => answer.with("settings", settings(workspace, position, only.as_ref(), arguments)?),
            "cost" => answer.with("cost", workspace.costs(position)),
            "printers" => answer.with("printers", printers(workspace)),
            "prices" => answer.with("prices", prices(workspace)),
            "prints" => answer.with("prints", prints(workspace, arguments)?),
            "strength" => {
                let (position, ids, wanted) = super::strength::wanted(workspace, arguments)?;
                answer.with("strength", super::strength::report(workspace, position, &ids, &wanted))
            }
            "history" => answer.with("history", history(workspace, position)),
            _ => answer,
        };
    }
    Ok(answer)
}
