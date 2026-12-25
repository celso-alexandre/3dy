use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use slicer_editor::{Batch, Command, Editor, Item, Origin, shape_change};
use slicer_layout::{Effort, Filling, Outlines, Problem, fill, fullest};
use slicer_model::{Document, Full, Machine, PlateId, Transform, Unit, UnitId};
use slicer_threemf::Source;

use super::compile::Compiler;
use super::cost::{CostGap, plate_cost, unit_costs};
use super::edit::{Ready, finish_ready, label};
use super::outside::queue;
use super::{is_on, number, round, text, whole};
use crate::answer::{Answer, fields};
use crate::outside::{Control, FilamentUse, Refusal, SliceRequest, SliceResult, Slicing};
use crate::prices::Prices;
use crate::text::{fail, say};
use crate::workspace::{Finish, Step, Workspace};

const GAP: f64 = 4.0;
const MOST_SLICES: usize = 12;
const LEAST_SHARE: f64 = 0.92;
pub const TOO_CLOSE: [&str; 3] = ["tower_collides", "pieces_collide", "outside_plate"];
const MOSTLY_WASTE: &str = "more than half is color change waste, shared by the pieces: this weight and these hours may be impossible together. Say so and offer the choices; do not try again";
const LEAST_MM: f64 = 15.0;

#[derive(Clone, Copy)]
struct Goal {
    is_tighter: bool,
    is_spaced: bool,
    units: Option<u32>,
    grams: Option<f64>,
    hours: Option<f64>,
    least_height: f64,
}

pub(crate) struct Kitchen {
    machines: Vec<Machine>,
    slicing: Arc<dyn Slicing>,
    heavy: Arc<Mutex<()>>,
    unit: UnitId,
    plate: PlateId,
    source: Option<Arc<Source>>,
    pub is_quiet: bool,
}

pub(crate) struct Tried {
    pub commands: Vec<Command>,
    pub document: Document,
    pub count: u32,
    full: Full,
    pub slices: Vec<(PlateId, SliceResult)>,
    height: f64,
    is_refused: bool,
    each: [f64; 2],
}

pub fn refused(problem: &Problem) -> Answer {
    match problem {
        Problem::UnknownUnit | Problem::NotOnAPlate => fail!("not_on_a_plate"),
        Problem::UnknownBed(_) => fail!("unknown_bed"),
        Problem::MembersOnMixedPlates => fail!("mixed_plates"),
        Problem::BrokenShape(_) => fail!("invalid_shape"),
        Problem::DoesNotFit | Problem::NoPlaceForTower(_) => fail!("not_even_one"),
    }
}

fn applied(document: &Document, machines: &[Machine], commands: &[Command]) -> Result<Document, Answer> {
    let mut editor = Editor::new(document.clone());
    editor.set_machines(machines.to_vec());
    editor.set_known_settings(crate::knowledge::Knowledge::standard().keys());
    let draft = editor.dry_run(&Batch::new(Origin::Claude, "", commands.to_vec()));
    draft.map(|draft| draft.document).map_err(|_| fail!("edit_refused"))
}

fn height(document: &Document, unit: &Unit) -> f64 {
    let mut measures = crate::bounds::Measures::default();
    let placed = document.plates.iter().flat_map(|plate| &plate.placements);
    let own = placed.filter(|placement| unit.members.iter().any(|member| member.object == placement.object));
    let heights = own.filter_map(|placement| Some(measures.piece(document.objects.get(&placement.object)?, placement)?.size()[2]));
    heights.fold(0.0, f64::max)
}

fn smaller(document: &Document, unit: &Unit, scale: f64) -> Vec<Command> {
    let change = |object: &slicer_model::ObjectId| {
        let copy = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == *object)?;
        let to = Transform(std::array::from_fn(|index| copy.transform.0[index] * if index < 9 { scale } else { 1.0 }));
        Some(Command::Reshape { object: object.clone().into(), change: shape_change(&copy.transform, &to)? })
    };
    if scale == 1.0 { Vec::new() } else { unit.members.iter().filter_map(|member| change(&member.object)).collect() }
}

impl Tried {
    fn weigh(&mut self, unit: &UnitId) {
        let mut only = self.document.clone();
        only.plates.retain(|plate| self.slices.iter().any(|(sliced, _)| *sliced == plate.id));
        let prices = Prices::default();
        let sliced = only.plates.iter().filter_map(|plate| {
            let (id, result) = self.slices.iter().find(|(sliced, _)| *sliced == plate.id)?;
            Some((id, (result, plate_cost(&only, plate, result, &prices))))
        });
        let costs = unit_costs(&only, &sliced.collect());
        let own = costs.into_iter().find(|cost| cost.unit == *unit).filter(|cost| matches!(cost.gap, None | Some(CostGap::NoPrice)));
        let whole = |grams: fn(&FilamentUse) -> f64| {
            let all: f64 = self.slices.iter().flat_map(|(_, slice)| &slice.filaments).map(grams).sum();
            all / f64::from(self.count.max(1))
        };
        self.each = own.map_or_else(|| [whole(|used| used.grams), whole(|used| used.wasted_grams)], |cost| [cost.each.grams, cost.purge_each.grams]);
    }

    fn grams_each(&self) -> f64 {
        self.each[0]
    }

    fn waste_each(&self) -> f64 {
        self.each[1]
    }

    fn hours(&self) -> f64 {
        self.slices.iter().map(|(_, slice)| slice.seconds as f64 / 3600.0).fold(0.0, f64::max)
    }

    fn is_safe(&self) -> bool {
        !self.is_refused && self.slices.iter().all(|(_, slice)| slice.safe_to_print)
    }
}

impl Kitchen {
    pub(crate) fn new(workspace: &Workspace, source: Option<Arc<Source>>, unit: UnitId, plate: PlateId) -> Self {
        let (slicing, heavy) = (workspace.outside.slicing.clone(), workspace.heavy.clone());
        Self { machines: workspace.machines.clone(), slicing, heavy, unit, plate, source, is_quiet: false }
    }

    pub(crate) fn densest(&mut self, document: &Document, known: u32, most: Option<u32>, control: &Control) -> Result<Option<Tried>, Answer> {
        let mut full = Full::TIGHT;
        while full.is_tight {
            let mut tried = self.place(document, 1.0, most, Some(full), most.is_none())?;
            if tried.count <= known {
                return Ok(None);
            }
            self.slice(&mut tried, control)?;
            if tried.is_safe() {
                return Ok(Some(tried));
            }
            full = full.wider();
        }
        Ok(None)
    }

    fn unit<'a>(&self, document: &'a Document) -> Result<&'a Unit, Answer> {
        document.units.get(&self.unit).ok_or_else(|| fail!("not_on_a_plate"))
    }

    fn place(&mut self, document: &Document, scale: f64, most: Option<u32>, full: Option<Full>, stays_full: bool) -> Result<Tried, Answer> {
        let unit = self.unit(document)?;
        let placed = slicer_model::pieces_on_plates(document);
        let absent = unit.members.iter().filter(|member| !placed.contains_key(&member.object));
        let mut commands: Vec<Command> = absent.map(|member| Command::LeaveUnit { name: None, object: member.object.clone().into() }).collect();
        if commands.len() == unit.members.len() {
            return Err(fail!("not_on_a_plate"));
        }
        commands.extend(smaller(document, unit, scale));
        let shaped = if commands.is_empty() { document.clone() } else { applied(document, &self.machines, &commands)? };
        let on = std::slice::from_ref(&self.plate);
        let filled = match full {
            Some(full) => fill(&shaped, &self.machines, Outlines, &self.unit, on, full, most, Effort::Best),
            None => fullest(&shaped, &self.machines, Outlines, &self.unit, on, most, Effort::Best),
        };
        let filling: Filling = filled.map_err(|problem| refused(&problem))?;
        let full = filling.full;
        commands.extend(filling.commands(&shaped, stays_full.then_some(full)));
        let document = applied(document, &self.machines, &commands)?;
        let height = height(&document, self.unit(&document)?);
        Ok(Tried { each: [0.0; 2], is_refused: false, height, commands, document, count: filling.count, full, slices: Vec::new() })
    }

    fn slice(&self, tried: &mut Tried, control: &Control) -> Result<(), Answer> {
        let _turn = if self.is_quiet { None } else { Some(queue(&self.heavy, control).ok_or_else(|| fail!("cancelled"))?) };
        let unit = self.unit(&tried.document)?;
        let has_unit = |plate: &&slicer_model::Plate| {
            plate.placements.iter().any(|placement| unit.members.iter().any(|member| member.object == placement.object))
        };
        let on = slicer_layout::plates_of(&tried.document, &self.unit, &self.plate);
        for plate in tried.document.plates.iter().filter(has_unit).filter(|plate| on.contains(&plate.id)) {
            control.report(say!("stage.trying", count = tried.count), None);
            let request = SliceRequest { document: tried.document.clone(), source: self.source.clone(), plate: plate.id.clone(), machine: plate.machine.clone() };
            let result = if self.is_quiet { self.slicing.slice_quietly(&request, control) } else { self.slicing.slice(&request, control) };
            match result {
                Ok(result) => tried.slices.push((plate.id.clone(), result)),
                Err(Refusal::Failed { code, .. }) if TOO_CLOSE.contains(&code.as_str()) => tried.is_refused = true,
                Err(refusal) => return Err(refusal.into()),
            }
        }
        tried.weigh(&self.unit);
        Ok(())
    }

    #[expect(clippy::too_many_arguments)]
    fn sliced(&mut self, document: &Document, scale: f64, most: Option<u32>, full: &mut Full, stays_full: bool, slices: &mut usize, control: &Control) -> Result<Tried, Answer> {
        loop {
            let mut tried = self.place(document, scale, most, Some(*full), stays_full)?;
            self.slice(&mut tried, control)?;
            *slices += 1;
            let is_last = tried.count < 2 || *slices >= MOST_SLICES;
            if tried.is_safe() || is_last && !tried.is_refused {
                return Ok(tried);
            }
            if is_last {
                return Err(fail!("tower_in_the_way"));
            }
            *full = full.wider();
        }
    }

    fn cook(&mut self, document: &Document, goal: Goal, mut full: Full, control: &Control) -> Result<Tried, Answer> {
        if goal.grams.is_none() && goal.hours.is_none() {
            let tried = self.place(document, 1.0, goal.units, (goal.is_spaced || goal.is_tighter).then_some(full), goal.units.is_none())?;
            let is_enough = !goal.is_tighter || goal.units.is_some_and(|units| units <= tried.count);
            if is_enough && !goal.is_tighter {
                return Ok(tried);
            }
            if !is_enough && let Some(denser) = self.densest(document, tried.count, goal.units, control)? {
                return Ok(denser);
            }
            return self.sliced(document, 1.0, goal.units, &mut full, goal.units.is_none(), &mut 0, control);
        }
        let (stays_full, mut slices, mut scale) = (goal.units.is_none(), 0, 1.0);
        let start = height(document, self.unit(document)?);
        let mut tried = self.sliced(document, scale, goal.units, &mut full, stays_full, &mut slices, control)?;
        if let Some(target) = goal.grams {
            let smallest = if start > goal.least_height { goal.least_height / start } else { 1.0 };
            let (mut power, mut heavy, mut light) = (2.2, (scale, tried.grams_each()), None);
            while slices < MOST_SLICES {
                let grams = tried.grams_each();
                let is_heavy = grams > target;
                if !is_heavy && (scale == 1.0 || grams >= target * LEAST_SHARE) || is_heavy && scale <= smallest {
                    break;
                }
                if is_heavy { heavy = (scale, grams) } else { light = Some((scale, grams)) }
                if let Some((small, less)) = light
                    && heavy.0 > small
                    && heavy.1 > less
                {
                    power = ((heavy.1 / less).ln() / (heavy.0 / small).ln()).clamp(1.2, 3.2);
                }
                let next = (scale * (target * 0.97 / grams.max(0.01)).powf(1.0 / power)).clamp(smallest, 1.0);
                scale = (next * 1000.0).floor() / 1000.0;
                tried = self.sliced(document, scale, goal.units, &mut full, stays_full, &mut slices, control)?;
            }
            if tried.grams_each() > target && light.is_some_and(|(known, _)| known != scale) {
                scale = light.map_or(scale, |(known, _)| known);
                tried = self.sliced(document, scale, goal.units, &mut full, stays_full, &mut slices, control)?;
            }
        }
        if let Some(limit) = goal.hours {
            let mut long = (f64::from(tried.count), tried.hours());
            while slices < MOST_SLICES && tried.hours() > limit && tried.count > 1 {
                long = (f64::from(tried.count), tried.hours());
                let guess = (long.0 * limit / long.1).floor().max(1.0) as u32;
                tried = self.sliced(document, scale, Some(guess), &mut full, false, &mut slices, control)?;
            }
            let known = (f64::from(tried.count), tried.hours());
            let each = (long.1 - known.1) / (long.0 - known.0).max(1.0);
            let more = known.0 + ((limit - known.1) / each.max(1e-6)).floor();
            let more = more.min(long.0 - 1.0).max(0.0) as u32;
            if slices < MOST_SLICES && known.1 <= limit && more > tried.count {
                let next = self.sliced(document, scale, Some(more), &mut full, false, &mut slices, control)?;
                if next.hours() <= limit {
                    tried = next;
                }
            }
            if tried.hours() > limit {
                return Err(fail!("too_long").with("hours_of_one", round(tried.hours())).with("units", tried.count));
            }
        }
        Ok(tried)
    }
}

fn plate_to_fill(workspace: &mut Workspace, position: usize, unit: &UnitId, name: Option<&str>) -> Result<PlateId, Answer> {
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let base = tabs[position].editor.revision();
    let mut compiler = Compiler::new(&mut tabs[position], machines, measures, String::new(), base);
    let state = compiler.state()?;
    let own = state.document.units.get(unit).ok_or_else(|| fail!("not_on_a_plate"))?;
    let holds = |plate: &slicer_model::Plate| plate.placements.iter().any(|placement| own.members.iter().any(|member| member.object == placement.object));
    let wanted = match name {
        Some(name) => compiler.plate(name)?,
        None => compiler.current_plate()?,
    };
    if state.plate(&wanted).is_some_and(holds) {
        return Ok(wanted);
    }
    let first = state.document.plates.iter().find(|plate| holds(plate)).filter(|_| name.is_none());
    first.map(|plate| plate.id.clone()).ok_or_else(|| fail!("not_on_a_plate"))
}

fn chosen(workspace: &mut Workspace, position: usize, arguments: &Value) -> Result<UnitId, Answer> {
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let base = tabs[position].editor.revision();
    if let Some(piece) = text(arguments, "piece") {
        let mut compiler = Compiler::new(&mut tabs[position], machines, measures, String::new(), base);
        let object = compiler.one_object(piece)?;
        return compiler.state()?.unit_of(&object).cloned().ok_or_else(|| fail!("not_on_a_plate"));
    }
    let tab = &mut tabs[position];
    let document = tab.editor.document();
    let asked = text(arguments, "plate").and_then(|name| tab.aliases.item(name));
    let asked = document.plates.iter().find(|plate| asked == Some(&Item::Plate(plate.id.clone())));
    let is_there = |unit: &Unit| asked.is_none_or(|plate| plate.placements.iter().any(|own| unit.members.iter().any(|member| member.object == own.object)));
    let on_plates = |unit: &&Unit| unit.count > 0 && is_there(unit);
    let selected = tab.selected.iter().find_map(|item| match item {
        Item::Piece(piece) => {
            let copy = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.id == *piece)?;
            document.units.values().find(|unit| unit.members.iter().any(|member| member.object == copy.object))
        }
        Item::Unit(unit) => document.units.get(unit),
        _ => None,
    });
    let mut all = document.units.values().filter(on_plates);
    let only = all.next().filter(|_| all.next().is_none());
    match selected.filter(|unit| is_there(unit)).or(only) {
        Some(unit) => Ok(unit.id.clone()),
        None => {
            let ids: Vec<UnitId> = document.units.values().filter(on_plates).map(|unit| unit.id.clone()).collect();
            let units: Vec<String> = ids.iter().map(|unit| tab.aliases.unit(unit)).collect();
            Err(fail!("which_piece").with("units", units))
        }
    }
}

pub fn fill_plate(workspace: &mut Workspace, arguments: &Value) -> Step {
    if arguments.get("machine").is_some() && !crate::profiles::is_ready() {
        let arguments = arguments.clone();
        return Step::Work {
            blocks: true,
            run: Box::new(move |_| {
                let _ = crate::profiles::printer_catalog();
                Box::new(move |workspace: &mut Workspace| fill_plate(workspace, &arguments)) as Finish
            }),
        };
    }
    match start(workspace, arguments) {
        Ok(step) => step,
        Err(answer) => Step::Answer(answer),
    }
}

fn start(workspace: &mut Workspace, arguments: &Value) -> Result<Step, Answer> {
    let position = workspace.find_tab(arguments)?;
    let goal = Goal {
        is_tighter: is_on(arguments, "tighter"),
        is_spaced: number(arguments, "gap_mm").is_some(),
        units: whole(arguments, "units"),
        grams: number(arguments, "grams_each"),
        hours: number(arguments, "max_hours"),
        least_height: number(arguments, "min_mm").unwrap_or(LEAST_MM),
    };
    let slicing = workspace.outside.slicing.clone();
    if (goal.is_tighter || goal.grams.is_some() || goal.hours.is_some()) && !slicing.is_available() {
        let refused = fail!("not_available.slicing").with("feature", "slicing");
        return Err(refused.with("possible_now", "fill by number, or as many as fit"));
    }
    let unit = chosen(workspace, position, arguments)?;
    let plate = plate_to_fill(workspace, position, &unit, text(arguments, "plate"))?;
    let others: Vec<PlateId> = slicer_layout::plates_of(workspace.tabs[position].editor.document(), &unit, &plate).into_iter().skip(1).collect();
    if !others.is_empty() && !is_on(arguments, "person_said_yes") && !is_on(arguments, "dry_run") {
        let aliases = &mut workspace.tabs[position].aliases;
        let others: Vec<String> = others.iter().map(|other| aliases.plate(other)).collect();
        return Err(super::files::needs_yes(fail!("needs_yes.other_plates")).with("plates_that_change_too", others));
    }
    let mut kitchen = Kitchen::new(workspace, workspace.tabs[position].source(), unit.clone(), plate);
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let tab = &mut tabs[position];
    let (base, id) = (tab.editor.revision(), tab.id.clone());
    let mut compiler = Compiler::new(tab, machines, measures, String::new(), base);
    if let Some(name) = text(arguments, "machine") {
        let machine = super::settings::machine_named(compiler.machines, name);
        let state = compiler.state()?;
        let own = state.document.units.get(&unit).ok_or_else(|| fail!("not_on_a_plate"))?;
        let plates = state.document.plates.iter().filter(|plate| {
            plate.placements.iter().any(|placement| own.members.iter().any(|member| member.object == placement.object))
        });
        let plates: Vec<PlateId> = plates.map(|plate| plate.id.clone()).collect();
        plates.iter().try_for_each(|plate| compiler.printer(plate, &machine))?;
    }
    let document = compiler.state()?.document.clone();
    let (mut before, printers, notes) = (std::mem::take(&mut compiler.commands), compiler.printers, compiler.notes);
    let known = document.units.get(&unit).and_then(|unit| unit.full).unwrap_or_default();
    let full = match number(arguments, "gap_mm") {
        Some(gap) => Full { extra_gap_tenths: ((gap - GAP).max(0.0) * 10.0).round() as u32, is_tight: false },
        None if known == Full::default() && (goal.grams.is_some() || goal.hours.is_some()) => Full::TIGHT,
        None => known,
    };
    let label = text(arguments, "label").map_or_else(|| say!("step.fill"), |_| label(arguments));
    let is_draft = is_on(arguments, "dry_run");
    Ok(Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            let tried = match kitchen.cook(&document, goal, full, control) {
                Ok(tried) => tried,
                Err(answer) => return Step::finish(answer),
            };
            if let Some(wanted) = goal.units.filter(|wanted| *wanted > tried.count) {
                let refused = fail!("fewer_fit", wanted = wanted, free = tried.count);
                return Step::finish(refused.with("units_that_fit", tried.count));
            }
            before.extend(tried.commands.iter().cloned());
            Box::new(move |workspace: &mut Workspace| {
                let Some(position) = workspace.tabs.iter().position(|open| open.id == id) else {
                    return Step::Answer(fail!("not_found.tab"));
                };
                let ready = Ready { commands: before, base, label, prices: Vec::new(), names: Vec::new(), notes, printers, replaced: Vec::new(), models: Vec::new(), is_placed: true };
                let Step::Answer(answer) = finish_ready(workspace, position, ready, is_draft) else {
                    return Step::Answer(fail!("internal_error"));
                };
                Step::Answer(if answer.failed { answer } else { told(workspace, position, answer, (tried, &unit), is_draft) })
            }) as Finish
        }),
    })
}

fn loose_offer(workspace: &mut Workspace, position: usize, unit: &UnitId) -> Value {
    let Workspace { tabs, machines, .. } = workspace;
    let tab = &mut tabs[position];
    let document = tab.editor.document();
    let Some(unit) = document.units.get(unit).filter(|unit| unit.members.len() > 1) else { return Value::Null };
    let mut offers = serde_json::Map::new();
    for plate in &document.plates {
        let found = slicer_layout::loose_that_fit(document, machines, &unit.id, &plate.id).unwrap_or_default();
        if !found.is_empty() {
            let fits = found.into_iter().map(|(object, count)| (tab.aliases.object(&object), json!(count))).collect();
            offers.insert(tab.aliases.plate(&plate.id), Value::Object(fits));
        }
    }
    Value::Object(offers)
}

fn told(workspace: &mut Workspace, position: usize, answer: Answer, (tried, unit): (Tried, &UnitId), is_draft: bool) -> Answer {
    let is_sliced = !tried.slices.is_empty();
    let warnings: Vec<String> = tried.slices.iter().flat_map(|(_, slice)| slice.warnings.iter().map(|warning| warning.words.clone())).collect();
    let answer = answer.with("count", tried.count).with("height_mm", round(tried.height));
    let answer = if is_sliced {
        let facts = fields([
            ("grams_each", json!(round(tried.grams_each()))),
            ("grams_each_without_purge", json!(round(tried.grams_each() - tried.waste_each()))),
            ("note", if tried.waste_each() > tried.grams_each() / 2.0 { json!(MOSTLY_WASTE) } else { Value::Null }),
            ("hours", json!(round(tried.hours()))),
            ("safe_to_print", json!(tried.is_safe())),
            ("warnings", json!(warnings)),
        ]);
        answer.with("sliced", facts)
    } else {
        answer.with("not_checked", "room for supports is an estimate; tighter: true makes sure by slicing, and often fits more")
    };
    let answer = answer.with("spacing", if tried.full.is_tight { "tight" } else { "roomy" });
    let offer = if is_draft { Value::Null } else { loose_offer(workspace, position, unit) };
    let answer = answer.with("loose_that_fit", offer);
    let answer = answer.with("extra_gap_mm", f64::from(tried.full.extra_gap_tenths) / 10.0);
    if !is_draft {
        let id = workspace.tabs[position].id.clone();
        workspace.keep_slices(&id, &tried.document, tried.slices);
    }
    answer
}
