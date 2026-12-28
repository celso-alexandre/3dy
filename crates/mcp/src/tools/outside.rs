use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::time::Duration;

use serde_json::{Value, json};
use slicer_editor::Revision;
use slicer_model::{Document, PlateId};
use slicer_threemf::Source;

use super::compile::Compiler;
use super::cost::{plate_cost, shown};
use super::{is_on, text, texts};
use crate::happening::Happening;
use crate::answer::{Answer, fields};
use crate::messages::slot_number;
use crate::outside::{Control, PictureRequest, PrintRequest, Refusal, SeenProblem, SliceRequest, SliceResult, Subject, View};
use crate::text::{fail, say};
use crate::workspace::{Finish, Sliced, Step, Tab, WindowEvent, Workspace};

struct Target {
    name: String,
    document: Document,
    plate: PlateId,
    revision: Option<Revision>,
}

pub fn queue<'a>(heavy: &'a Mutex<()>, control: &Control) -> Option<MutexGuard<'a, ()>> {
    loop {
        match heavy.try_lock() {
            Ok(guard) => return Some(guard),
            Err(TryLockError::Poisoned(poisoned)) => return Some(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) if control.is_cancelled() => return None,
            Err(TryLockError::WouldBlock) => {
                control.report(say!("stage.queued"), None);
                std::thread::sleep(Duration::from_millis(20));
            }
        }
    }
}

fn plate(workspace: &mut Workspace, position: usize, name: Option<&str>) -> Result<PlateId, Answer> {
    let Workspace { tabs, machines, measures, .. } = workspace;
    let base = tabs[position].editor.revision();
    let mut compiler = Compiler::new(&mut tabs[position], machines, measures, String::new(), base);
    match name {
        Some(name) => compiler.plate(name),
        None => compiler.current_plate(),
    }
}

fn is_same_object(first: &slicer_model::Object, second: &slicer_model::Object) -> bool {
    first.parts.len() == second.parts.len()
        && (first.color, &first.overrides) == (second.color, &second.overrides)
        && first.parts.iter().zip(&second.parts).all(|(first, second)| {
            Arc::ptr_eq(&first.mesh, &second.mesh)
                && Arc::ptr_eq(&first.paint, &second.paint)
                && (&first.kind, first.color, &first.transform, &first.overrides) == (&second.kind, second.color, &second.transform, &second.overrides)
        })
}

fn targets(workspace: &mut Workspace, position: usize, names: &[String]) -> Result<Vec<Target>, Answer> {
    let mut targets = Vec::new();
    let named: Vec<Option<&String>> = if names.is_empty() { vec![None] } else { names.iter().map(Some).collect() };
    for name in named {
        let tab = &workspace.tabs[position].id;
        let draft = workspace.drafts.iter().find(|draft| Some(&draft.id) == name && draft.tab == *tab);
        if let Some(draft) = draft {
            let own = workspace.tabs[position].editor.document();
            let has_pieces = |plate: &&slicer_model::Plate| !plate.placements.is_empty();
            let is_changed = |plate: &&slicer_model::Plate| {
                let is_new = |placement: &slicer_model::Placement| match (own.objects.get(&placement.object), draft.document.objects.get(&placement.object)) {
                    (Some(old), Some(new)) => !is_same_object(old, new),
                    _ => true,
                };
                !own.plates.contains(plate) || plate.placements.iter().any(is_new)
            };
            let all: Vec<&slicer_model::Plate> = draft.document.plates.iter().filter(has_pieces).collect();
            let changed: Vec<&slicer_model::Plate> = all.iter().copied().filter(is_changed).collect();
            targets.extend(if changed.is_empty() { all } else { changed }.into_iter().map(|plate| Target {
                name: format!("{} {}", draft.id, plate.label),
                document: draft.document.clone(),
                plate: plate.id.clone(),
                revision: None,
            }));
            continue;
        }
        let plate = plate(workspace, position, name.map(String::as_str))?;
        let tab = &mut workspace.tabs[position];
        targets.push(Target {
            name: tab.aliases.plate(&plate),
            document: tab.editor.document().clone(),
            revision: Some(tab.editor.plate_revision(&plate)),
            plate,
        });
    }
    Ok(targets)
}

pub fn slice(workspace: &mut Workspace, arguments: &Value) -> Step {
    let found = workspace.find_tab(arguments);
    let found = found.and_then(|position| Ok((position, targets(workspace, position, &texts(arguments, "targets"))?)));
    let (position, targets) = match found {
        Ok(found) => found,
        Err(answer) => return Step::Answer(answer),
    };
    let tab = workspace.tabs[position].id.clone();
    let mut known: Vec<Option<SliceResult>> = Vec::new();
    for target in &targets {
        let fresh = target.revision.and_then(|_| workspace.fresh_slice(&workspace.tabs[position], &target.plate));
        known.push(fresh.cloned());
    }
    if known.iter().all(Option::is_some) {
        let results = targets.into_iter().zip(known.into_iter().flatten()).collect();
        let source = workspace.tabs[position].source();
        return Step::Answer(sliced(workspace, &tab, &source, results));
    }
    let (slicing, heavy, source) = (workspace.outside.slicing.clone(), workspace.heavy.clone(), workspace.tabs[position].source());
    let machines = workspace.machines.clone();
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            let Some(_turn) = queue(&heavy, control) else { return Step::finish(fail!("cancelled")) };
            let mut results = Vec::new();
            for (target, known) in targets.into_iter().zip(known) {
                control.report(say!("stage.slicing", plate = target.name), None);
                let machine = target
                    .document
                    .plates
                    .iter()
                    .find(|plate| plate.id == target.plate)
                    .and_then(|plate| plate.machine.clone());
                let request = SliceRequest { document: target.document.clone(), source: source.clone(), plate: target.plate.clone(), machine };
                let refused = || crate::tower::refusal(&request.document, &machines, &request.plate);
                match known.map_or_else(|| refused().map_or_else(|| slicing.slice(&request, control), Err), Ok) {
                    Ok(result) => results.push((target, result)),
                    Err(refusal) => return Step::finish(refusal.into()),
                }
            }
            Box::new(move |workspace: &mut Workspace| Step::Answer(sliced(workspace, &tab, &source, results))) as Finish
        }),
    }
}

pub fn slice_by_person(workspace: &mut Workspace, tab: &str, plate: &PlateId, is_quiet: bool) -> Step {
    let Some(open) = workspace.tabs.iter().find(|open| open.id == tab) else {
        return Step::Answer(fail!("not_found.tab"));
    };
    let (document, revision) = (open.editor.document().clone(), open.editor.plate_revision(plate));
    let machine = document.plates.iter().find(|own| own.id == *plate).and_then(|plate| plate.machine.clone());
    let request = SliceRequest { document, source: open.source(), plate: plate.clone(), machine };
    let (slicing, heavy, tab) = (workspace.outside.slicing.clone(), workspace.heavy.clone(), tab.to_owned());
    let machines = workspace.machines.clone();
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            let refused = crate::tower::refusal(&request.document, &machines, &request.plate);
            let turn = if is_quiet || refused.is_some() { None } else { queue(&heavy, control) };
            let result = match (&turn, refused) {
                (_, Some(refusal)) => Err(refusal),
                _ if is_quiet => slicing.slice_quietly(&request, control),
                (Some(_), _) => slicing.slice(&request, control),
                (None, _) => Err(Refusal::Cancelled),
            };
            drop(turn);
            Box::new(move |workspace: &mut Workspace| {
                let plate = request.plate;
                match result {
                    Ok(result) => {
                        workspace.slices.insert((tab.clone(), plate.clone()), Sliced { revision, source: request.source, result });
                        workspace.tell(WindowEvent::Sliced { tab, plate });
                    }
                    Err(refusal) => workspace.tell(WindowEvent::SliceFailed { tab, plate, refusal }),
                }
                Step::Answer(Answer::new(json!({})))
            }) as Finish
        }),
    }
}

fn sliced(workspace: &mut Workspace, tab: &str, source: &Option<Arc<Source>>, results: Vec<(Target, SliceResult)>) -> Answer {
    let mut described = Vec::new();
    let is_current = results.iter().all(|(target, _)| target.revision.is_some());
    for (target, result) in results {
        let Some(plate) = target.document.plates.iter().find(|plate| plate.id == target.plate) else { continue };
        let cost = plate_cost(&target.document, plate, &result, &workspace.prices);
        let wasted: f64 = result.filaments.iter().map(|used| used.wasted_grams).sum();
        let changed =
            workspace.tabs.iter().find(|open| open.id == tab).map(|open| open.editor.plate_revision(&target.plate));
        let mut entry = vec![("target", json!(target.name))];
        if let Some(tab) = workspace.tabs.iter_mut().find(|open| open.id == tab).filter(|_| !is_current) {
            let only_this = [(&plate.id, (&result, cost.clone()))].into();
            entry.push(("units", json!(super::cost::units_told(&target.document, &only_this, &mut tab.aliases, Some(&plate.id)))));
        }
        entry.extend(shown(&cost));
        entry.extend([
            ("plate_purge_grams", json!(super::round(wasted))),
            ("first_color", json!(result.first_color.map(slot_number))),
            ("safe_to_print", json!(result.safe_to_print)),
            ("next", if result.safe_to_print { Value::Null } else { json!(crate::outside::MAKE_SAFE) }),
            ("warnings", crate::outside::told_warnings(Some(plate), &result.warnings)),
            (
                "outdated",
                if target.revision.is_some() && changed != target.revision { json!(true) } else { Value::Null },
            ),
        ]);
        described.push(fields(entry));
        if let Some(revision) = target.revision {
            workspace.tell(WindowEvent::Sliced { tab: tab.to_owned(), plate: target.plate.clone() });
            workspace.slices.insert((tab.to_owned(), target.plate), Sliced { revision, source: source.clone(), result });
        }
    }
    let position = workspace.tabs.iter().position(|open| open.id == tab);
    let units = position.filter(|_| is_current).map(|position| workspace.costs(position)["units"].clone());
    Answer::new(fields([("units", units.unwrap_or_default()), ("slices", json!(described)), ("currency", json!("$"))]))
}

pub fn view(workspace: &mut Workspace, arguments: &Value) -> Step {
    let request = match picture_request(workspace, arguments) {
        Ok(request) => request,
        Err(answer) => return Step::Answer(answer),
    };
    let tab = match workspace.find_tab(arguments) {
        Ok(position) => workspace.tabs[position].id.clone(),
        Err(answer) => return Step::Answer(answer),
    };
    let pictures = workspace.outside.pictures.clone();
    let is_draft = text(arguments, "of").is_some_and(|name| name.starts_with("dr"));
    let (points_out, layer) = (is_on(arguments, "point_out") && !is_draft, request.layer.and_then(|layer| u32::try_from(layer).ok()));
    Step::Work {
        blocks: false,
        run: Box::new(move |control| match pictures.draw(&request, control) {
            Ok(view) => {
                let size = request.size;
                Box::new(move |workspace: &mut Workspace| {
                    let position = workspace.tabs.iter().position(|open| open.id == tab);
                    if let (true, Some(position), Some((plate, spot))) = (points_out && !workspace.is_taken_over, position, view.looks_at.clone()) {
                        workspace.tell_place(position, Happening { plate: Some(plate), pieces: vec![spot.piece.clone()], spot: Some(spot), layer, ..Happening::default() });
                    }
                    let mut answer = match workspace.tab_mut(&tab) {
                        Some(tab) => describe_view(&view, tab),
                        None => Answer::new(json!({"view": view.id})),
                    };
                    answer = answer.with("size", json!(size));
                    answer.picture = Some(view.picture);
                    Step::Answer(answer)
                }) as Finish
            }
            Err(refusal) => Step::finish(refusal.into()),
        }),
    }
}

fn describe_view(view: &View, tab: &mut Tab) -> Answer {
    let has_parts = |object| tab.editor.document().objects.get(object).is_some_and(|object| object.parts.len() > 1);
    let split: Vec<bool> = view.spots.iter().map(|spot| has_parts(&spot.object)).collect();
    let seen = view.spots.iter().zip(split).filter(|(spot, _)| spot.pixel.is_some());
    let spots: Vec<Value> = seen
        .map(|(spot, has_parts)| {
            let part = if has_parts { json!(tab.aliases.part(&spot.object, &spot.part)) } else { Value::Null };
            fields([
                ("n", json!(spot.number)),
                ("piece", json!(tab.aliases.object(&spot.object))),
                ("part", part),
                ("color", json!(slot_number(spot.slot))),
                ("around", json!(spot.around.map(slot_number))),
                ("mm2", json!((spot.square_millimeters * 100.0).round() / 100.0)),
                ("cell", json!(spot.cell)),
                ("pixel", json!(spot.pixel)),
            ])
        })
        .collect();
    let parts = view.parts.iter().map(|part| {
        fields([
            ("n", json!(part.number)),
            ("color", json!(part.slot.map(slot_number))),
            ("mm2", json!(part.square_millimeters.round())),
            ("pixel", json!(part.pixel)),
        ])
    });
    let parts: Vec<Value> = parts.collect();
    let unseen = view.spots.len() - spots.len() + view.more_spots;
    let numbered = |entries: Vec<(usize, String)>| {
        Value::Object(entries.into_iter().map(|(number, name)| (number.to_string(), json!(name))).collect())
    };
    let plates = view.plates.iter().map(|(number, plate)| (*number, tab.aliases.plate(plate))).collect();
    let plates = numbered(plates);
    let pieces = view.pieces.iter().map(|(number, piece)| (*number, tab.aliases.piece(piece))).collect();
    let pieces = numbered(pieces);
    let problems: Vec<Value> = view
        .problems
        .iter()
        .map(|(problem, piece)| {
            let code = match problem {
                SeenProblem::OutsidePlate => "outside_plate",
                SeenProblem::MayTouch => "may_touch",
            };
            json!({"problem": code, "piece": tab.aliases.piece(piece)})
        })
        .collect();
    Answer::new(json!({"view": view.id}))
        .with("grid", json!(view.grid))
        .with("mm_per_pixel", json!(view.millimeters_per_pixel.map(|scale| (scale * 1000.0).round() / 1000.0)))
        .with("spots", spots)
        .with("parts", parts)
        .with("spots_not_shown", if unseen > 0 { json!(unseen) } else { Value::Null })
        .with("plates", plates)
        .with("pieces", pieces)
        .with("problems", problems)
        .with("cannot_mark", json!(view.not_marked))
}

fn picture_request(workspace: &mut Workspace, arguments: &Value) -> Result<PictureRequest, Answer> {
    let position = workspace.find_tab(arguments)?;
    let wanted = text(arguments, "of");
    let tab = workspace.tabs[position].id.clone();
    let draft = workspace.drafts.iter().find(|draft| Some(draft.id.as_str()) == wanted && draft.tab == tab);
    let (document, subject) = match (draft, wanted) {
        (Some(draft), _) => (draft.document.clone(), Subject::AllPlates),
        (None, Some("all")) => (workspace.tabs[position].editor.document().clone(), Subject::AllPlates),
        (None, Some(name)) if !name.starts_with('p') => {
            if let Some(slicer_editor::Item::Object(id)) = workspace.tabs[position].aliases.item(name).cloned()
                && !workspace.tabs[position].editor.document().objects.contains_key(&id)
                && let Some(draft) = workspace.drafts.iter().rev().find(|draft| draft.tab == tab && draft.document.objects.contains_key(&id))
            {
                return Ok(picture_of(arguments, draft.document.clone(), Subject::Object(id)));
            }
            let Workspace { tabs, machines, measures, .. } = &mut *workspace;
            let base = tabs[position].editor.revision();
            let object =
                Compiler::new(&mut tabs[position], machines, measures, String::new(), base).one_object(name)?;
            (tabs[position].editor.document().clone(), Subject::Object(object))
        }
        (None, name) => {
            let plate = plate(workspace, position, name)?;
            (workspace.tabs[position].editor.document().clone(), Subject::Plate(plate))
        }
    };
    Ok(picture_of(arguments, document, subject))
}

fn picture_of(arguments: &Value, document: Document, subject: Subject) -> PictureRequest {
    let size = match text(arguments, "size") {
        Some("small") => [448, 336],
        Some("large") => [1008, 1008],
        _ => [672, 504],
    };
    PictureRequest {
        parts: arguments.get("parts").and_then(Value::as_u64).map(|count| count.clamp(1, 80) as usize),
        document,
        subject,
        angles: texts(arguments, "angles"),
        zoom: text(arguments, "zoom").map(str::to_owned),
        marks: texts(arguments, "mark"),
        layer: arguments.get("layer").and_then(Value::as_i64),
        color_by: text(arguments, "color_by").map(str::to_owned),
        grid: is_on(arguments, "grid"),
        size,
    }
}

pub fn export(workspace: &mut Workspace, arguments: &Value) -> Step {
    let prepared = workspace.find_tab(arguments).and_then(|position| {
        let plate = plate(workspace, position, text(arguments, "plate"))?;
        let tab = &workspace.tabs[position];
        let Some(path) = &tab.path else { return Err(fail!("name_needed")) };
        let document = tab.editor.document().clone();
        let tab_source = tab.source();
        let own = document.plates.iter().position(|own| own.id == plate).unwrap_or(0);
        let machine = document.plates.get(own).and_then(|plate| plate.machine.clone());
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = format!("{stem} {}.gcode.3mf", own + 1);
        let target = match text(arguments, "folder") {
            Some(folder) => std::path::Path::new(folder).join(name),
            None => path.with_file_name(name),
        };
        let target = workspace.folders.writing(&target.to_string_lossy(), Some(path))?;
        if slicer_guard::may_exist(&target) && !is_on(arguments, "person_said_yes") {
            return Err(super::files::needs_yes(fail!("needs_yes.replace", file = crate::folders::shown(&target))));
        }
        Ok((SliceRequest { document, source: tab_source, plate, machine }, target))
    });
    let (request, target) = match prepared {
        Ok(prepared) => prepared,
        Err(answer) => return Step::Answer(answer),
    };
    let slicing = workspace.outside.slicing.clone();
    let heavy: Arc<Mutex<()>> = workspace.heavy.clone();
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            let Some(_turn) = queue(&heavy, control) else { return Step::finish(fail!("cancelled")) };
            let told = |warnings: &[crate::outside::FoundWarning]| crate::outside::told_warnings(request.document.plates.iter().find(|plate| plate.id == request.plate), warnings);
            let result = match slicing.slice(&request, control) {
                Ok(result) if !result.safe_to_print => {
                    return Step::finish(fail!("not_safe_to_print").with("warnings", told(&result.warnings)));
                }
                Ok(result) => result,
                Err(refusal) => return Step::finish(refusal.into()),
            };
            Step::finish(match slicing.export(&request, &target, control) {
                Ok(()) => {
                    let warnings = (!result.warnings.is_empty()).then(|| told(&result.warnings));
                    Answer::new(json!({"exported": target.to_string_lossy()})).with("warnings", warnings.unwrap_or(Value::Null))
                }
                Err(refusal) => refusal.into(),
            })
        }),
    }
}

pub fn compare(workspace: &mut Workspace, arguments: &Value) -> Step {
    let mut prepared = || {
        let asked = super::texts(arguments, "compare");
        let [ours, theirs] = &asked[..] else {
            return Err(fail!("bad_arguments").with("where", "compare").with("reason", "two files, ours first"));
        };
        let theirs = workspace.folders.sliced(theirs)?;
        let position = workspace.find_tab(arguments).ok();
        let named = position.filter(|position| matches!(workspace.tabs[*position].aliases.item(ours), Some(slicer_editor::Item::Plate(_))));
        let Some(position) = named else { return Ok((crate::outside::Sliced::File(workspace.folders.sliced(ours)?), theirs)) };
        let plate = plate(workspace, position, Some(ours))?;
        let tab = &workspace.tabs[position];
        let document = tab.editor.document().clone();
        let machine = document.plates.iter().find(|own| own.id == plate).and_then(|own| own.machine.clone());
        Ok((crate::outside::Sliced::Plate(Box::new(SliceRequest { document, source: tab.source(), plate, machine })), theirs))
    };
    let (ours, theirs) = match prepared() {
        Ok(prepared) => prepared,
        Err(answer) => return Step::Answer(answer),
    };
    let slicing = workspace.outside.slicing.clone();
    let heavy: Arc<Mutex<()>> = workspace.heavy.clone();
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            let turn = matches!(ours, crate::outside::Sliced::Plate(_)).then(|| queue(&heavy, control));
            if matches!(turn, Some(None)) {
                return Step::finish(fail!("cancelled"));
            }
            Step::finish(match slicing.compare(&ours, &theirs, control) {
                Ok(lines) => Answer::new(json!({"differences": lines})),
                Err(refusal) => refusal.into(),
            })
        }),
    }
}

pub fn print(workspace: &mut Workspace, arguments: &Value) -> Result<Answer, Answer> {
    let position = workspace.find_tab(arguments)?;
    let plate = plate(workspace, position, text(arguments, "plate"))?;
    let document = workspace.tabs[position].editor.document().clone();
    let own = document.plates.iter().find(|own| own.id == plate).and_then(|plate| plate.machine.clone());
    let machine =
        text(arguments, "machine").map(|name| super::settings::machine_named(&workspace.machines, name)).or(own);
    let Some(machine) = machine else { return Err(fail!("machine_needed")) };
    if workspace.machines.iter().all(|known| known.id != machine) {
        return Err(fail!("unknown_machine", machine = machine.0));
    }
    workspace
        .outside
        .printing
        .open_window(&PrintRequest { document, plate, machine: machine.clone() })
        .map_err(Answer::from)?;
    Ok(Answer::new(
        json!({"window_opened": true, "machine": machine.0, "next": "the person presses Print; it has not started"}),
    ))
}
