use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};
use slicer_editor::{Command, Revision};
use slicer_model::{ColorId, Document, Object, Paint, PartPaint, Placement, PlateId, SlotIndex};
use slicer_package::paint::{renumber, states};

use super::compile::{Compiler, object_target};
use super::edit::{finish, label};
use super::{is_on, number, text, whole};
use crate::answer::Answer;
use crate::messages::slot_number;
use crate::outside::{
    Area, BrushAction, BrushNote, BrushProblem, BrushRequest, CompareRequest, Control, EyeColors, Partner, Pictures, Sticker,
};
use crate::text::fail;
use crate::workspace::{Finish, Step, Workspace};

struct Repaint {
    base: ColorId,
    parts: Vec<(Option<ColorId>, Paint)>,
}

fn broken() -> Answer {
    fail!("broken_paint")
}

impl Repaint {
    fn of(object: &Object) -> Self {
        let parts = object.parts.iter().map(|part| (part.color, part.paint.color.clone())).collect();
        Self { base: object.color, parts }
    }

    fn recolor(&mut self, from: &BTreeSet<ColorId>, to: ColorId) -> Result<(), Answer> {
        let change = |state: u8| if from.contains(&ColorId(state)) { to.0 } else { state };
        if from.contains(&self.base) {
            self.base = to;
        }
        for (color, paint) in &mut self.parts {
            *color = color.map(|own| if from.contains(&own) { to } else { own });
            *paint = paint.replace_texts(|text| renumber(text, change)).map_err(|_| broken())?;
        }
        Ok(())
    }

    fn object(&self, original: &Object) -> Object {
        let mut object = original.clone();
        object.color = self.base;
        for (part, (color, paint)) in object.parts.iter_mut().zip(&self.parts) {
            part.color = *color;
            part.paint = Arc::new(PartPaint { color: paint.clone(), ..(*part.paint).clone() });
        }
        object
    }

    fn used(&self, part: usize) -> Result<BTreeSet<ColorId>, Answer> {
        let mut colors = BTreeSet::from([self.base]);
        if let Some((color, paint)) = self.parts.get(part) {
            colors.extend(*color);
            for text in paint.used_texts() {
                colors.extend(states(text).map_err(|_| broken())?.into_iter().map(ColorId));
            }
        }
        colors.remove(&ColorId(0));
        Ok(colors)
    }
}

fn colors_of(map: &BTreeMap<ColorId, SlotIndex>, slot: SlotIndex) -> BTreeSet<ColorId> {
    map.iter().filter(|(_, mapped)| **mapped == slot).map(|(color, _)| *color).collect()
}

enum Stroke {
    Whole(ColorId),
    Clean,
    Recolor { from: BTreeSet<ColorId>, to: ColorId },
    Brush { view: String, area: Area, action: BrushAction, only_on: Vec<ColorId> },
}

struct Plan {
    object: Object,
    placement: Placement,
    map: BTreeMap<ColorId, SlotIndex>,
    strokes: Vec<Stroke>,
}

struct Painted {
    new: Repaint,
    changed: BTreeMap<(ColorId, ColorId), f64>,
    points: Vec<[f64; 3]>,
    view: Option<String>,
    from: Option<[f64; 3]>,
    notes: Vec<BrushNote>,
}

const WHERE_IT_WORKS: &str = "color and erase: parts, spots, touching, line. blend_in: spots, touching. smooth: line. eyes, mouth, cheeks, dot, copy: at. clean, widen: all with a view";

fn wrong(index: usize, field: &str, reason: &str) -> Answer {
    fail!("bad_arguments").with("where", format!("strokes[{index}].{field}")).with("reason", reason)
}

fn pixel(value: Option<&Value>) -> Option<[f64; 2]> {
    let [x, y] = value?.as_array()?.as_slice() else { return None };
    Some([x.as_f64()?, y.as_f64()?])
}

fn area(on: &Value, index: usize) -> Result<Area, Answer> {
    let number = |field: &str| on.get(field).and_then(Value::as_f64).filter(|value| *value > 0.0 && *value <= 500.0);
    let missing = |field: &str| wrong(index, &format!("on.{field}"), "missing or out of range");
    let numbers = |field: &str| {
        let listed = on.get(field).and_then(Value::as_array)?;
        Some(listed.iter().filter_map(Value::as_u64).filter_map(|number| usize::try_from(number).ok()).collect::<Vec<_>>())
    };
    if on.get("all").is_some() {
        return Ok(Area::All);
    }
    if let Some(parts) = numbers("parts") {
        return Ok(Area::Parts(parts));
    }
    if let Some(spots) = numbers("spots") {
        return Ok(Area::Spots(spots));
    }
    if on.get("touching").is_some() {
        return pixel(on.get("touching")).map(Area::Touching).ok_or_else(|| missing("touching"));
    }
    let millimeters = || number("mm").ok_or_else(|| missing("mm"));
    if let Some(points) = on.get("line").and_then(Value::as_array) {
        let points: Vec<[f64; 2]> = points.iter().filter_map(|point| pixel(Some(point))).collect();
        return if points.is_empty() { Err(missing("line")) } else { Ok(Area::Line { points, millimeters: millimeters()? }) };
    }
    let pixel = pixel(on.get("at")).ok_or_else(|| missing("at"))?;
    Ok(Area::At { pixel, millimeters: millimeters()? })
}

fn plan(compiler: &mut Compiler, piece: &str, strokes: &[Value]) -> Result<Plan, Answer> {
    let id = compiler.one_object(piece)?;
    let state = compiler.state()?;
    let object = state.document.objects.get(&id).ok_or_else(|| compiler.missing(piece))?;
    let Some((plate, placement)) = state.copies(&id).next() else { return Err(compiler.missing(piece)) };
    let plate_id: PlateId = plate.id.clone();
    let mut map = placement.color_map.clone();
    let mut planned = Vec::new();
    for (index, stroke) in strokes.iter().enumerate() {
        compiler.operation = index;
        let on = stroke.get("on").unwrap_or(&Value::Null);
        let only = stroke.get("only_on").and_then(Value::as_array).into_iter().flatten();
        let only: Vec<u32> = only.filter_map(Value::as_u64).filter_map(|number| u32::try_from(number).ok()).collect();
        let mut from = BTreeSet::new();
        for number in whole(on, "color").iter().chain(&only) {
            let colors = colors_of(&map, compiler.slot(plate, *number)?);
            if colors.is_empty() {
                return Err(wrong(index, "on", "the piece does not use this color"));
            }
            from.extend(colors);
        }
        let kind = text(stroke, "do").unwrap_or_default();
        let mut color_of = |compiler: &mut Compiler, field: &str| -> Result<Option<ColorId>, Answer> {
            let Some(number) = whole(stroke, field) else { return Ok(None) };
            let slot = compiler.slot(plate, number)?;
            let known = colors_of(&map, slot).into_iter().next();
            let color = match known {
                Some(color) => color,
                None => {
                    let color = compiler.color_of_slot(object, &plate_id, slot)?;
                    map.insert(color, slot);
                    color
                }
            };
            Ok(Some(color))
        };
        let color = color_of(compiler, "color")?;
        let needs_color = matches!(kind, "color" | "eyes" | "mouth" | "cheeks" | "dot");
        if needs_color && color.is_none() {
            return Err(wrong(index, "color", "missing"));
        }
        let (view, color) = (text(on, "view").map(str::to_owned), color.unwrap_or(ColorId(0)));
        let Some(view) = view else {
            planned.push(match kind {
                "erase" if on.get("all").is_some() => Stroke::Clean,
                "color" if from.is_empty() => Stroke::Whole(color),
                "color" => Stroke::Recolor { from, to: color },
                _ => return Err(wrong(index, "on", "this action needs a view")),
            });
            continue;
        };
        let sticker = match kind {
            "eyes" => Some(Sticker::Eyes(EyeColors {
                pupil: color,
                white: color_of(compiler, "white")?,
                iris: color_of(compiler, "iris")?,
                highlight: color_of(compiler, "highlight")?,
            })),
            "mouth" => Some(Sticker::Mouth(color)),
            "cheeks" => Some(Sticker::Cheeks(color)),
            "dot" => Some(Sticker::Dot(color)),
            _ => None,
        };
        let action = match (sticker, kind) {
            (Some(sticker), _) => {
                let partner = match stroke.get("partner") {
                    Some(Value::Bool(false)) => Partner::Alone,
                    Some(place @ Value::Array(_)) => Partner::At(pixel(Some(place)).ok_or_else(|| wrong(index, "partner", "a pixel, or false"))?),
                    _ => Partner::Find,
                };
                BrushAction::Stick { sticker, wide: number(stroke, "wide_mm"), partner }
            }
            (None, "color") => BrushAction::Color(color),
            (None, "erase") => BrushAction::Erase,
            (None, "smooth") => BrushAction::Smooth,
            (None, "clean" | "widen") => BrushAction::Clean { widen: kind == "widen" },
            (None, "copy") => {
                let from = pixel(stroke.get("from")).ok_or_else(|| wrong(index, "from", "missing"))?;
                BrushAction::Copy { from, mirrored: stroke.get("mirrored") != Some(&Value::Bool(false)) }
            }
            _ => BrushAction::BlendIn,
        };
        planned.push(Stroke::Brush { view, area: area(on, index)?, action, only_on: from.into_iter().collect() });
    }
    Ok(Plan { object: object.clone(), placement: placement.clone(), map, strokes: planned })
}

fn brush_refused(problem: &BrushProblem, index: usize) -> Answer {
    let answer = match problem {
        BrushProblem::ViewNotFound => fail!("view_outdated.gone"),
        BrushProblem::PieceChanged => fail!("view_outdated.changed"),
        BrushProblem::OtherPiece => fail!("nothing_there.other_piece"),
        BrushProblem::NothingThere => fail!("nothing_there.empty"),
        BrushProblem::NoSpotThere => fail!("nothing_there.no_spot"),
        BrushProblem::NoSuchSpot(number) => fail!("no_such_spot", number = number),
        BrushProblem::NoSuchPart(number) => fail!("no_such_part", number = number),
        BrushProblem::NoPartsShown => fail!("bad_arguments").with("reason", "this view was made without parts; ask view with parts"),
        BrushProblem::WrongArea => fail!("bad_arguments").with("reason", WHERE_IT_WORKS),
    };
    answer.with("stroke", index)
}

fn apply(plan: &Plan, pictures: &dyn Pictures, control: &Control) -> Result<Painted, Answer> {
    let mut painted = Painted { new: Repaint::of(&plan.object), changed: BTreeMap::new(), points: Vec::new(), view: None, from: None, notes: Vec::new() };
    for (index, stroke) in plan.strokes.iter().enumerate() {
        if control.is_cancelled() {
            return Err(fail!("cancelled"));
        }
        let new = &mut painted.new;
        match stroke {
            Stroke::Clean => new.parts.iter_mut().for_each(|(_, paint)| *paint = Paint::default()),
            Stroke::Whole(color) => {
                new.base = *color;
                new.parts.iter_mut().for_each(|part| *part = (None, Paint::default()));
            }
            Stroke::Recolor { from, to } => new.recolor(from, *to)?,
            Stroke::Brush { view, area, action, only_on } => {
                let request = BrushRequest {
                    view: view.clone(),
                    object: plan.object.clone(),
                    placement: plan.placement.clone(),
                    painted: new.object(&plan.object),
                    area: area.clone(),
                    action: action.clone(),
                    only_on: only_on.clone(),
                };
                let brushed = pictures.brush(&request, control).map_err(|problem| brush_refused(&problem, index))?;
                for (part, paint) in brushed.parts {
                    new.parts[part].1 = paint;
                }
                for (from, to, size) in brushed.changed {
                    *painted.changed.entry((from, to)).or_default() += size;
                }
                painted.points.extend(brushed.points);
                painted.notes.extend(brushed.notes);
                painted.from = brushed.from;
                painted.view = Some(view.clone());
            }
        }
    }
    if painted.view.is_some() && painted.changed.is_empty() && plan.strokes.iter().all(|stroke| matches!(stroke, Stroke::Brush { .. })) {
        return Err(fail!("nothing_changed").with("notes", noted(&painted.notes)));
    }
    Ok(painted)
}

fn commands(plan: &Plan, painted: &Painted) -> Result<Vec<Command>, Answer> {
    let (object, new) = (&plan.object, &painted.new);
    let mut commands = Vec::new();
    if new.base != object.color {
        commands.push(Command::SetObjectColor { object: object_target(&object.id), color: new.base });
    }
    for (index, part) in object.parts.iter().enumerate() {
        let (color, paint) = &new.parts[index];
        let (object, part_id) = (object_target(&object.id), part.id.clone().into());
        if *color != part.color {
            commands.push(Command::SetPartColor { object: object.clone(), part: part.id.clone().into(), color: *color });
        }
        if *paint != part.paint.color {
            let colors = new.used(index)?;
            let finished = slicer_paint::finish_changes(&crate::prepare_mesh(&part.mesh).surface, &part.paint.color, paint, &part.paint.finished);
            let paint = Arc::new(PartPaint { color: paint.clone(), finished, ..(*part.paint).clone() });
            commands.push(Command::ApplyPaint { object, part: part_id, paint, colors });
        }
    }
    Ok(commands)
}

pub fn paint(workspace: &mut Workspace, arguments: &Value) -> Step {
    let strokes: Vec<Value> = arguments.get("strokes").and_then(Value::as_array).cloned().unwrap_or_default();
    let pictures = workspace.outside.pictures.clone();
    let needs_view = strokes.iter().any(|stroke| stroke.get("on").is_some_and(|on| on.get("view").is_some()));
    if needs_view && !pictures.is_available() {
        let answer = fail!("not_available.painting").with("feature", "pictures");
        return Step::Answer(answer.with("possible_now", "do color on a color or on all; do erase on all"));
    }
    let position = match workspace.find_tab(arguments) {
        Ok(position) => position,
        Err(answer) => return Step::Answer(answer),
    };
    let base = Revision(arguments.get("base_rev").and_then(Value::as_u64).unwrap_or(0));
    let label = label(arguments);
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let mut compiler = Compiler::new(&mut tabs[position], machines, measures, label.clone(), base);
    let planned = plan(&mut compiler, text(arguments, "piece").unwrap_or_default(), &strokes);
    let mut mapping = std::mem::take(&mut compiler.commands);
    let tab = workspace.tabs[position].id.clone();
    let revision = workspace.tabs[position].editor.revision().0;
    let plan = match planned {
        Ok(plan) => plan,
        Err(answer) => return Step::Answer(answer.with("rev", revision)),
    };
    let is_doubtful = |stroke: &Stroke| matches!(stroke, Stroke::Brush { action: BrushAction::Clean { .. } | BrushAction::Smooth, .. });
    let needs_look = plan.strokes.iter().any(is_doubtful);
    let is_draft = needs_look || is_on(arguments, "dry_run");
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            let applied = apply(&plan, pictures.as_ref(), control);
            let ready = applied.and_then(|painted| Ok((commands(&plan, &painted)?, painted)));
            let (new, painted) = match ready {
                Ok(ready) => ready,
                Err(answer) => return Step::finish(answer.with("rev", revision)),
            };
            mapping.extend(new);
            Box::new(move |workspace: &mut Workspace| {
                let Some(position) = workspace.tabs.iter().position(|open| open.id == tab) else {
                    return Step::Answer(fail!("not_found.tab"));
                };
                let before = workspace.tabs[position].editor.document().clone();
                let Step::Answer(answer) = finish(workspace, position, mapping, base, label, is_draft) else {
                    return Step::Answer(fail!("internal_error"));
                };
                if answer.failed {
                    return Step::Answer(answer);
                }
                if let Some(point) = middle(&painted.points) {
                    workspace.mark_spot(&tab, crate::happening::Spot { piece: plan.placement.id.clone(), point, from: painted.from });
                }
                let draft = text(&answer.data, "draft").and_then(|id| workspace.drafts.iter().find(|draft| draft.id == id));
                let after = draft.map_or_else(|| workspace.tabs[position].editor.document().clone(), |draft| draft.document.clone());
                let answer = answer.with("changed_mm2", described(&plan, &painted)).with("notes", noted(&painted.notes));
                let answer = if needs_look { answer.with("next", "a preview: nothing changed yet. Look at the picture; to apply it: edit with apply_draft") } else { answer };
                if pictures.is_available() { compared(pictures, plan, painted, (before, after), answer) } else { Step::Answer(answer) }
            }) as Finish
        }),
    }
}

fn middle(points: &[[f64; 3]]) -> Option<[f64; 3]> {
    let mean = [0, 1, 2].map(|axis| points.iter().map(|point| point[axis]).sum::<f64>() / points.len().max(1) as f64);
    let away = |point: &[f64; 3]| (0..3).map(|axis| (point[axis] - mean[axis]).powi(2)).sum::<f64>();
    points.iter().min_by(|first, second| away(first).total_cmp(&away(second))).copied()
}

fn described(plan: &Plan, painted: &Painted) -> Vec<Value> {
    let number = |color: &ColorId| plan.map.get(color).copied().map(slot_number);
    let entry = |((from, to), size): (&(ColorId, ColorId), &f64)| {
        json!({"from": number(from), "to": number(to), "mm2": (size * 100.0).round() / 100.0})
    };
    painted.changed.iter().map(entry).collect()
}

fn compared(pictures: Arc<dyn Pictures>, plan: Plan, painted: Painted, (before, after): (Document, Document), answer: Answer) -> Step {
    let request = CompareRequest { before, after, object: plan.object.id, view: painted.view, points: painted.points };
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            Step::finish(match pictures.compare(&request, control) {
                Ok(view) => {
                    let mut answer = answer.with("view", view.id).with("mm_per_pixel", json!(view.millimeters_per_pixel.map(|scale| (scale * 1000.0).round() / 1000.0))).with("picture", "left: before, right: after; paint only on the right half");
                    answer.picture = Some(view.picture);
                    answer
                }
                Err(_) => answer.with("picture", "could not be drawn; the change was made"),
            })
        }),
    }
}

fn noted(notes: &[BrushNote]) -> Vec<Value> {
    let describe = |note: &BrushNote| match note {
        BrushNote::NoPartner => json!("the other side was not found by symmetry: give partner as a pixel, or false for one side only"),
        BrushNote::TooSmall { white, iris } => {
            let left: Vec<&str> = [white.then_some("white"), iris.then_some("iris")].into_iter().flatten().collect();
            json!({"left_out_because_too_small_to_print": left})
        }
        BrushNote::MayBeOldEye { pieces, square_millimeters } => {
            json!({"kept_near_the_eyes_maybe_old_paint_or_eyebrow": {"pieces": pieces, "mm2": (square_millimeters * 100.0).round() / 100.0}})
        }
        BrushNote::TakenAlong { square_millimeters, undecided } => {
            let rounded = |size: &f64| (size * 100.0).round() / 100.0;
            json!({"thin_leftovers_of_the_old_color_beside_it_painted_too_mm2": rounded(square_millimeters), "larger_leftovers_kept_mm2": rounded(undecided)})
        }
        BrushNote::Cleaned { specks, doubtful, thin } => json!({"specks_removed": specks, "larger_ones_kept": doubtful, "too_thin_to_print": thin}),
    };
    notes.iter().map(describe).collect()
}
