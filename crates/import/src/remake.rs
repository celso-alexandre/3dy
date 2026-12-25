use std::collections::{BTreeMap, BTreeSet};

use slicer_editor::{Batch, Command, Editor, GestureId, Origin};
use slicer_model::{Document, Machine, Object, ObjectId, PartKind, Placement, Plate, PlateId, Settings};
use slicer_profiles::Target;

use crate::flat::linear;
use crate::join::{Carried, Into, JoinProblem, join};
use crate::replace::{ReplaceProblem, ReplaceReport, Replacing, copies, replace_piece, resemblance};
use crate::vector::Point;

const SAME_NAME: f64 = 0.35;
const LEAST_ALIKE: f64 = 0.6;
const LEAST_SIZE: f64 = 0.55;
const SAME_PROPORTIONS: f64 = 1.005;
const MOST_COMPARISONS: usize = 200;
const LARGEST_COMPARISON: usize = 3_000_000;

#[derive(Clone, Debug, PartialEq)]
pub struct SwappedPiece {
    pub object: ObjectId,
    pub model: ObjectId,
    pub name: String,
    pub report: ReplaceReport,
    pub copies: usize,
    pub copies_in_file: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GonePiece {
    pub object: ObjectId,
    pub name: String,
    pub copies: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectReport {
    pub swapped: Vec<SwappedPiece>,
    pub unchanged: Vec<ObjectId>,
    pub added: Vec<(ObjectId, String)>,
    pub joined: Vec<Carried>,
    pub gone: Vec<GonePiece>,
    pub failed: Vec<(ObjectId, String, ReplaceProblem)>,
    pub not_added: Vec<(ObjectId, String, JoinProblem)>,
    pub settings_left: Vec<(PlateId, Vec<String>)>,
}

#[derive(Clone, Debug)]
pub struct ProjectReplaced {
    pub steps: Vec<Vec<Command>>,
    pub report: ProjectReport,
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProjectProblem {
    NoSuchPlate,
    NoShape,
    NothingAlike,
}

struct Candidate<'a> {
    object: &'a Object,
    copies: usize,
    size: Point,
    triangles: usize,
}

fn candidates<'a>(document: &'a Document, plates: &[&'a Plate]) -> Vec<Candidate<'a>> {
    let mut counts: BTreeMap<&ObjectId, (usize, &Placement)> = BTreeMap::new();
    for placement in plates.iter().flat_map(|plate| &plate.placements) {
        counts.entry(&placement.object).or_insert((0, placement)).0 += 1;
    }
    let candidate = |(id, (copies, placement)): (&ObjectId, (usize, &Placement))| {
        let object = document.objects.get(id)?;
        let shape = linear(&placement.transform);
        let (mut low, mut high) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        let solid = || object.parts.iter().filter(|part| part.kind == PartKind::Normal && !part.mesh.triangles.is_empty());
        for part in solid() {
            for vertex in &part.mesh.vertices {
                let point = crate::vector::turn(crate::flat::placed(*vertex, &part.transform), &shape);
                (0..3).for_each(|axis| (low[axis], high[axis]) = (low[axis].min(point[axis]), high[axis].max(point[axis])));
            }
        }
        let mut size: Point = std::array::from_fn(|axis| high[axis] - low[axis]);
        size.sort_by(f64::total_cmp);
        let triangles = solid().map(|part| part.mesh.triangles.len()).sum();
        (triangles > 0 && size.iter().all(|side| side.is_finite())).then_some(Candidate { object, copies, size, triangles })
    };
    counts.into_iter().filter_map(candidate).collect()
}

fn same_name(first: &str, second: &str) -> bool {
    let plain = |name: &str| {
        let name = name.trim().to_lowercase();
        [".stl", ".obj", ".3mf", ".step", ".stp"].iter().find_map(|ending| name.strip_suffix(ending)).unwrap_or(&name).to_owned()
    };
    !first.trim().is_empty() && plain(first) == plain(second)
}

fn is_same_shape(old: &Object, new: &Object) -> bool {
    let shape = |object: &Object| -> Vec<(usize, usize)> { object.parts.iter().filter(|part| part.kind == PartKind::Normal).map(|part| (part.mesh.vertices.len(), part.mesh.triangles.len())).collect() };
    shape(old) == shape(new)
        && old.parts.iter().filter(|part| part.kind == PartKind::Normal).zip(new.parts.iter().filter(|part| part.kind == PartKind::Normal)).all(|(old, new)| {
            let is_still = old.transform.0.iter().zip(&new.transform.0).all(|(old, new)| (old - new).abs() < 1e-3);
            is_still && old.mesh.triangles == new.mesh.triangles && old.mesh.vertices.iter().flatten().zip(new.mesh.vertices.iter().flatten()).all(|(old, new)| (old - new).abs() < 1e-3)
        })
}

fn is_unchanged(own: &Candidate, theirs: &Candidate) -> bool {
    let ratios: Point = std::array::from_fn(|axis| own.size[axis] / theirs.size[axis].max(1e-9));
    let (least, most) = (ratios.iter().copied().fold(f64::INFINITY, f64::min), ratios.iter().copied().fold(0.0, f64::max));
    most <= least * SAME_PROPORTIONS && is_same_shape(own.object, theirs.object)
}

fn matches(document: &Document, other: &Document, old: &[Candidate], new: &[Candidate]) -> Vec<(usize, usize)> {
    if let ([_], [_]) = (old, new) {
        return vec![(0, 0)];
    }
    let mut scored: Vec<(f64, usize, usize)> = Vec::new();
    let mut unclear: Vec<(f64, usize, usize)> = Vec::new();
    for (a, own) in old.iter().enumerate() {
        for (b, theirs) in new.iter().enumerate() {
            let name = if same_name(&own.object.name, &theirs.object.name) { SAME_NAME } else { 0.0 };
            if is_same_shape(own.object, theirs.object) {
                scored.push((2.0 + name + if own.copies == theirs.copies { 0.1 } else { 0.0 }, a, b));
                continue;
            }
            let near: f64 = (0..3).map(|axis| (own.size[axis] + 0.5) / (theirs.size[axis] + 0.5)).map(|ratio| ratio.min(1.0 / ratio)).product();
            if name > 0.0 || near > LEAST_SIZE {
                unclear.push((near + name, a, b));
            }
        }
    }
    let settle = |scored: &mut Vec<(f64, usize, usize)>, found: &mut Vec<(usize, usize)>| {
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
        for (_, a, b) in scored.drain(..) {
            if found.iter().all(|(own, theirs)| *own != a && *theirs != b) {
                found.push((a, b));
            }
        }
    };
    let mut found = Vec::new();
    settle(&mut scored, &mut found);
    unclear.retain(|(_, a, b)| found.iter().all(|(own, theirs)| own != a && theirs != b));
    unclear.sort_by(|a, b| b.0.total_cmp(&a.0).then((a.1, a.2).cmp(&(b.1, b.2))));
    let mut work = 0;
    for (_, a, b) in unclear.into_iter().take(MOST_COMPARISONS) {
        let name = if same_name(&old[a].object.name, &new[b].object.name) { SAME_NAME } else { 0.0 };
        let is_only_name = name > 0.0
            && old.iter().filter(|own| same_name(&own.object.name, &new[b].object.name)).count() == 1
            && new.iter().filter(|theirs| same_name(&old[a].object.name, &theirs.object.name)).count() == 1;
        work += old[a].triangles + new[b].triangles;
        let share = if work < LARGEST_COMPARISON { resemblance(document, &old[a].object.id, other, &new[b].object.id) } else { 0.0 };
        let score = share + name + if is_only_name { 1.0 } else { 0.0 };
        if score > LEAST_ALIKE + if name > 0.0 { SAME_NAME } else { 0.0 } || is_only_name {
            scored.push((score, a, b));
        }
    }
    settle(&mut scored, &mut found);
    found.sort_unstable();
    found
}

fn home(plates: &[&Plate], object: &ObjectId) -> Option<usize> {
    plates.iter().position(|plate| plate.placements.iter().any(|placement| placement.object == *object))
}

fn plate_pairs(old: &[&Plate], new: &[&Plate], pairs: &[(ObjectId, ObjectId)]) -> BTreeMap<usize, usize> {
    let mut votes: BTreeMap<(usize, usize), usize> = BTreeMap::new();
    for (own, theirs) in pairs {
        if let Some(pair) = home(new, theirs).zip(home(old, own)) {
            *votes.entry(pair).or_default() += 1;
        }
    }
    let mut ordered: Vec<_> = votes.into_iter().collect();
    ordered.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut found: BTreeMap<usize, usize> = BTreeMap::new();
    let mut taken = BTreeSet::new();
    for ((theirs, own), _) in ordered {
        if !found.contains_key(&theirs) && taken.insert(own) {
            found.insert(theirs, own);
        }
    }
    for (index, plate) in new.iter().enumerate() {
        let is_labeled = |own: &(usize, &&Plate)| !plate.label.trim().is_empty() && own.1.label.trim() == plate.label.trim() && !taken.contains(&own.0);
        if let Some((own, _)) = old.iter().enumerate().find(is_labeled).filter(|_| !found.contains_key(&index)) {
            taken.insert(own);
            found.insert(index, own);
        }
    }
    if let ([_], [_]) = (old, new) {
        found.insert(0, 0);
    }
    found
}

fn only(other: &Document, plate: &PlateId, wanted: &BTreeSet<&ObjectId>) -> Document {
    let mut subset = other.clone();
    subset.plates.retain(|own| own.id == *plate);
    subset.plates.iter_mut().for_each(|plate| plate.placements.retain(|placement| wanted.contains(&placement.object)));
    subset.unplaced.clear();
    subset.detached.clear();
    let used: BTreeSet<ObjectId> = subset.plates.iter().flat_map(|plate| &plate.placements).map(|placement| placement.object.clone()).collect();
    subset.objects.retain(|id, _| used.contains(id));
    for unit in subset.units.values_mut() {
        unit.members.retain(|member| used.contains(&member.object));
        unit.full = None;
        unit.loose.clear();
    }
    subset.units.retain(|_, unit| !unit.members.is_empty());
    subset
}

fn left(own: &Settings, theirs: &Settings) -> Vec<String> {
    theirs.iter().filter(|(key, value)| own.get(*key) != Some(value)).map(|(key, _)| key.clone()).collect()
}

pub fn replace_project(document: &Document, only_plate: Option<&PlateId>, other: &Document, replacing: &Replacing, target: Option<&Target>, machines: &[Machine]) -> Result<ProjectReplaced, ProjectProblem> {
    let old_plates: Vec<&Plate> = document.plates.iter().filter(|plate| only_plate.is_none_or(|only| plate.id == *only)).collect();
    if old_plates.is_empty() {
        return Err(ProjectProblem::NoSuchPlate);
    }
    let new_plates: Vec<&Plate> = other.plates.iter().collect();
    let (old, new) = (candidates(document, &old_plates), candidates(other, &new_plates));
    if new.is_empty() {
        return Err(ProjectProblem::NoShape);
    }
    let found = matches(document, other, &old, &new);
    if found.is_empty() && !old.is_empty() {
        return Err(ProjectProblem::NothingAlike);
    }

    let mut working = Editor::new(document.clone());
    working.set_machines(machines.to_vec());
    let gesture = GestureId(1);
    let run = |editor: &mut Editor, commands: Vec<Command>, steps: &mut Vec<Vec<Command>>| {
        let is_done = editor.run(Batch::new(Origin::Person, "", commands.clone()).in_gesture(gesture)).is_ok();
        if is_done {
            steps.push(commands);
        }
        is_done
    };
    let mut steps = Vec::new();
    let mut report = ProjectReport { swapped: Vec::new(), unchanged: Vec::new(), added: Vec::new(), joined: Vec::new(), gone: Vec::new(), failed: Vec::new(), not_added: Vec::new(), settings_left: Vec::new() };
    let mut pairs = Vec::new();
    for (own, theirs) in &found {
        let (own, theirs) = (&old[*own], &new[*theirs]);
        let (id, model) = (own.object.id.clone(), theirs.object.id.clone());
        pairs.push((id.clone(), model.clone()));
        let wants_paint = replacing.paint == crate::PaintFrom::New;
        if !wants_paint && is_unchanged(own, theirs) && own.copies == theirs.copies {
            report.unchanged.push(id);
            continue;
        }
        match replace_piece(working.document(), &id, other, Some(&model), replacing) {
            Err(problem) => report.failed.push((id, own.object.name.clone(), problem)),
            Ok(replaced) => {
                if run(&mut working, replaced.commands, &mut steps) {
                    report.swapped.push(SwappedPiece { object: id, model, name: own.object.name.clone(), report: replaced.report, copies: copies(document, &own.object.id).count(), copies_in_file: theirs.copies });
                } else {
                    report.failed.push((id, own.object.name.clone(), ReplaceProblem::NothingNew));
                }
            }
        }
    }
    let gone = old.iter().filter(|own| pairs.iter().all(|(id, _)| *id != own.object.id));
    report.gone = gone.map(|own| GonePiece { object: own.object.id.clone(), name: own.object.name.clone(), copies: own.copies }).collect();

    let homes = plate_pairs(&old_plates, &new_plates, &pairs);
    let fresh: BTreeSet<&ObjectId> = new.iter().map(|theirs| &theirs.object.id).filter(|id| pairs.iter().all(|(_, model)| model != *id)).collect();
    for (index, plate) in new_plates.iter().enumerate() {
        if let Some(own) = homes.get(&index).map(|own| old_plates[*own]) {
            let settings = left(&own.settings.process.changes, &plate.settings.process.changes);
            if !settings.is_empty() {
                report.settings_left.push((own.id.clone(), settings));
            }
        }
        let wanted: BTreeSet<&ObjectId> = plate.placements.iter().map(|placement| &placement.object).filter(|id| fresh.contains(id)).collect();
        if wanted.is_empty() {
            continue;
        }
        let subset = only(other, &plate.id, &wanted);
        let into = homes.get(&index).map(|own| Into::Plate(old_plates[*own].id.clone())).or_else(|| only_plate.map(|only| Into::Plate(only.clone()))).unwrap_or(Into::NewPlates);
        let named = |id: &ObjectId| other.objects.get(id).map(|object| object.name.clone()).unwrap_or_default();
        let joined = join(working.document(), &subset, &into, target, machines).or_else(|problem| match (&into, only_plate) {
            (Into::Plate(_), None) => join(working.document(), &subset, &Into::NewPlates, target, machines),
            _ => Err(problem),
        });
        match joined {
            Ok(joined) => {
                if run(&mut working, joined.commands, &mut steps) {
                    report.joined.push(joined.carried);
                    report.added.extend(wanted.into_iter().map(|id| (id.clone(), named(id))));
                } else {
                    report.not_added.extend(wanted.into_iter().map(|id| (id.clone(), named(id), JoinProblem::NothingToAdd)));
                }
            }
            Err(problem) => report.not_added.extend(wanted.into_iter().map(|id| (id.clone(), named(id), problem.clone()))),
        }
    }
    Ok(ProjectReplaced { steps, report })
}
