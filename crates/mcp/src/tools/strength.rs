use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};
use slicer_editor::{Command, shape_change};
use slicer_model::{ColorId, Document, Mesh, Object, ObjectId, Part, PartId, PartKind, PartPaint, SettingValue, Settings, Transform};
use slicer_package::paint::states;
use slicer_strength::{Bar, Joint, Point, Report, Risk, brace};

use super::compile::{Compiler, object_target};
use super::{inspect, number, round, text, texts};
use crate::answer::{Answer, fields};
use crate::bounds::{Linear, Measures, apply, linear, multiply, transform, translation};
use crate::outside::Control;
use crate::strength::{known_strength, strength_of};
use crate::text::{fail, say};
use crate::workspace::{Finish, Step, Workspace};

const MOST_PIECES: usize = 8;
const MOST_SPOTS: usize = 6;
const LOAD_BAR: f64 = 2.0;
const LEAST_INFILL: f64 = 5.0;
const SAFE: f64 = 3.0;
const MOST_ROUNDS: usize = 3;
const LEAST_BRACE: f64 = 3.6;
const MOST_BRACE: f64 = 40.0;

#[derive(Clone)]
pub struct Wanted {
    pub object: Object,
    pub shape: Linear,
}

fn turned(angle: f64) -> Linear {
    let (sine, cosine) = angle.sin_cos();
    [cosine, sine, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 1.0]
}

fn unturned(shape: &Linear) -> (Linear, f64) {
    let rows: [&[f64]; 3] = [&shape[0..3], &shape[3..6], &shape[6..9]];
    let flat = |row: &[f64]| row[0].hypot(row[1]);
    let row = rows.into_iter().find(|row| flat(row) > 0.3 * flat(row).hypot(row[2])).unwrap_or(rows[0]);
    let angle = row[1].atan2(row[0]);
    (multiply(shape, &turned(-angle)), angle)
}

enum Spot<'a> {
    Joint(&'a Joint),
    Bar(&'a Bar),
    Sheet(&'a slicer_strength::Thin),
}

impl Spot<'_> {
    fn center(&self) -> Point {
        match self {
            Self::Joint(joint) => joint.center,
            Self::Bar(bar) => bar.center,
            Self::Sheet(sheet) => sheet.center,
        }
    }

    fn is_weak(&self) -> bool {
        match self {
            Self::Joint(joint) => joint.risk() < Risk::Doubtful,
            Self::Bar(bar) => bar.is_held_at_both_ends && bar.width < LOAD_BAR,
            Self::Sheet(_) => false,
        }
    }

    fn path(&self) -> Option<(Vec<Point>, f64)> {
        match self {
            Self::Joint(joint) => Some((joint.path(), joint.brace_width())),
            Self::Bar(bar) => Some((bar.path.clone(), LEAST_BRACE.max(1.4 * bar.width))),
            Self::Sheet(_) => None,
        }
    }

    fn describe(&self) -> Vec<(&'static str, Value)> {
        match self {
            Self::Joint(joint) => {
                let breaks = match joint.risk() {
                    Risk::NotPrinted => "too_thin_to_print",
                    Risk::Fragile => "likely",
                    Risk::Doubtful => "unlikely",
                };
                vec![
                    ("kind", json!(if joint.is_neck { "neck" } else { "joint" })),
                    ("width_mm", json!(round(joint.width))),
                    ("needs_mm", json!(round(joint.needed()))),
                    ("holds_mm", json!(round(joint.holds))),
                    ("breaks", json!(breaks)),
                    ("splits_between_layers", if joint.is_across_layers { json!(true) } else { Value::Null }),
                ]
            }
            Self::Bar(bar) => {
                let breaks = match (self.is_weak(), bar.width < SAFE) {
                    (true, _) => "likely",
                    (false, true) => "if_forced",
                    (false, false) => "unlikely",
                };
                vec![
                    ("kind", json!(if bar.is_held_at_both_ends { "ring_or_bar" } else { "rod" })),
                    ("width_mm", json!(round(bar.width))),
                    ("needs_mm", json!(SAFE)),
                    ("length_mm", json!(round(bar.length))),
                    ("breaks", json!(breaks)),
                ]
            }
            Self::Sheet(sheet) => vec![
                ("kind", json!("thin_sheet")),
                ("width_mm", json!(round(sheet.width))),
                ("size_mm", json!(sheet.size.map(round))),
                ("breaks", json!("if_forced")),
            ],
        }
    }
}

fn spots(report: &Report) -> Vec<Spot<'_>> {
    let joints = report.joints.iter().map(Spot::Joint);
    joints.chain(report.bars.iter().map(Spot::Bar)).chain(report.thin.iter().map(Spot::Sheet)).take(MOST_SPOTS).collect()
}

pub fn weak_joints(object: &Object) -> Option<Vec<String>> {
    let report = known_strength(object, &[1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0])?;
    let is_weak = |spot: &Spot| matches!(spot, Spot::Joint(_)) && spot.is_weak();
    let names: Vec<String> = spots(&report).iter().enumerate().filter(|(_, spot)| is_weak(spot)).map(|(index, _)| format!("w{}", index + 1)).collect();
    (!names.is_empty()).then_some(names)
}

fn verdict(report: &Report) -> &'static str {
    let spots = spots(report);
    if spots.iter().any(Spot::is_weak) {
        "weak"
    } else if spots.is_empty() {
        "strong"
    } else {
        "strong_except_details"
    }
}

fn describe(object: &Object, shape: &Linear, name: String, measures: &mut Measures) -> Value {
    let (own, angle) = unturned(shape);
    let (Some(report), Some(bounds)) = (known_strength(object, &own), measures.object(object, shape)) else {
        return fields([("id", json!(name)), ("verdict", json!("not_measured"))]);
    };
    let middle = bounds.center();
    let place = |point: Point| {
        let point = apply(point, &turned(angle));
        [round(point[0] - middle[0]), round(point[1] - middle[1]), round(point[2] - bounds.low[2])]
    };
    let narrowest = report.waist.as_ref().map_or(json!("no place narrower than the parts it joins"), |waist| {
        json!({"width_mm": round(waist.width), "holds_mm": round(waist.holds), "at_mm": place(waist.center)})
    });
    let listed = spots(&report).into_iter().enumerate().map(|(index, spot)| {
        let start = [("id", json!(format!("w{}", index + 1)))];
        fields(start.into_iter().chain(spot.describe()).chain([("at_mm", json!(place(spot.center())))]))
    });
    fields([
        ("id", json!(name)),
        ("verdict", json!(verdict(&report))),
        ("size_mm", super::space::size(&bounds)),
        ("spots", json!(listed.collect::<Vec<_>>())),
        ("narrowest", if report.joints.is_empty() { narrowest } else { Value::Null }),
    ])
}

pub fn measured(wanted: &[Wanted], control: &Control) -> Option<()> {
    for (index, Wanted { object, shape }) in wanted.iter().enumerate() {
        control.report(say!("stage.strength"), Some(index as f64 / wanted.len() as f64));
        if control.is_cancelled() {
            return None;
        }
        strength_of(object, &unturned(shape).0, control.stop());
    }
    Some(())
}

pub fn is_known(wanted: &Wanted) -> bool {
    known_strength(&wanted.object, &unturned(&wanted.shape).0).is_some()
}

pub fn wanted(workspace: &mut Workspace, arguments: &Value) -> Result<(usize, Vec<ObjectId>, Vec<Wanted>), Answer> {
    let position = workspace.find_tab(arguments)?;
    let Workspace { tabs, machines, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let base = tab.editor.revision();
    let mut compiler = Compiler::new(tab, machines, measures, String::new(), base);
    let named = texts(arguments, "of").into_iter().chain(text(arguments, "piece").map(str::to_owned));
    let mut objects: Vec<ObjectId> = Vec::new();
    for name in named {
        objects.push(compiler.one_object(&name)?);
    }
    let plate = text(arguments, "plate").map(|plate| compiler.plate(plate)).transpose()?;
    let state = compiler.state()?;
    if objects.is_empty() {
        for (own, placement) in state.placed() {
            if plate.as_ref().is_none_or(|plate| *plate == own.id) && !objects.contains(&placement.object) {
                objects.push(placement.object.clone());
            }
        }
    }
    let mut kinds: Vec<Wanted> = Vec::new();
    let mut known: Vec<ObjectId> = Vec::new();
    for id in &objects {
        let (Some(object), Some((_, placement))) = (state.document.objects.get(id), state.copies(id).next()) else { continue };
        let (shape, meshes) = (linear(&placement.transform), object.parts.iter().map(|part| &part.mesh));
        let own = unturned(&shape).0;
        let is_same = |known: &Wanted| {
            known.object.parts.len() == object.parts.len()
                && known.object.parts.iter().map(|part| &part.mesh).zip(meshes.clone()).all(|(first, second)| Arc::ptr_eq(first, second))
                && unturned(&known.shape).0.iter().zip(&own).all(|(first, second)| (first - second).abs() < 1e-6)
        };
        if known.len() < MOST_PIECES && !kinds.iter().any(is_same) {
            kinds.push(Wanted { object: object.clone(), shape });
            known.push(id.clone());
        }
    }
    Ok((position, known, kinds))
}

pub fn report(workspace: &mut Workspace, position: usize, ids: &[ObjectId], wanted: &[Wanted]) -> Vec<Value> {
    let Workspace { tabs, measures, .. } = workspace;
    let tab = &mut tabs[position];
    let document = tab.editor.document();
    let mut described = Vec::new();
    for (id, wanted) in ids.iter().zip(wanted) {
        let mut found = describe(&wanted.object, &wanted.shape, tab.aliases.object(id), measures);
        if let Some(shell) = weak_shell(document, id) {
            found["weak_shell"] = json!(shell);
            if found["verdict"] != "weak" {
                found["verdict"] = json!("weak_shell");
            }
        }
        described.push(found);
    }
    described
}

fn weak_shell(document: &Document, id: &ObjectId) -> Option<String> {
    let object = document.objects.get(id)?;
    let plate = document.plates.iter().find(|plate| plate.placements.iter().any(|placement| placement.object == *id))?;
    let number = |key: &str| {
        let own = object.overrides.get(key).or_else(|| slicer_editor::effective(&document.profiles, &plate.settings.process, key))?;
        let text = match own {
            SettingValue::One(text) => text,
            SettingValue::Many(texts) => texts.first()?,
        };
        text.trim_end_matches('%').trim().parse::<f64>().ok()
    };
    let (walls, infill) = (number("wall_loops")?, number("sparse_infill_density")?);
    let is_weak = walls < 2.0 || infill < LEAST_INFILL;
    is_weak.then(|| format!("{walls} walls and {infill}% infill: the piece can crush or crack even where it is thick"))
}

pub fn inspect(workspace: &mut Workspace, arguments: &Value) -> Step {
    let (_, _, pieces) = match wanted(workspace, arguments) {
        Ok(found) => found,
        Err(answer) => return Step::Answer(answer),
    };
    let arguments = arguments.clone();
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            if measured(&pieces, control).is_none() {
                return Step::finish(fail!("cancelled"));
            }
            Box::new(move |workspace: &mut Workspace| inspect::inspect(workspace, &arguments).into()) as Finish
        }),
    }
}

fn color_near(object: &Object, shape: &Linear, center: Point, reach: f64) -> Option<ColorId> {
    let mut areas: BTreeMap<ColorId, f64> = BTreeMap::new();
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        let (turn, offset, base) = (linear(&part.transform), translation(&part.transform), part.color.unwrap_or(object.color));
        let place = |vertex: [f32; 3]| {
            let point = apply(vertex.map(f64::from), &turn);
            apply(std::array::from_fn(|axis| point[axis] + offset[axis]), shape)
        };
        let points: Vec<Point> = part.mesh.vertices.iter().map(|vertex| place(*vertex)).collect();
        for (index, triangle) in part.mesh.triangles.iter().enumerate() {
            let Some(corners) = triangle.iter().map(|at| points.get(*at as usize)).collect::<Option<Vec<_>>>() else { continue };
            let middle: Point = std::array::from_fn(|axis| corners.iter().map(|corner| corner[axis]).sum::<f64>() / 3.0);
            let away: f64 = (0..3).map(|axis| (middle[axis] - center[axis]).powi(2)).sum();
            if away > reach * reach {
                continue;
            }
            let side = |corner: usize| -> Point { std::array::from_fn(|axis| corners[corner][axis] - corners[0][axis]) };
            let (first, second) = (side(1), side(2));
            let across = [
                first[1] * second[2] - first[2] * second[1],
                first[2] * second[0] - first[0] * second[2],
                first[0] * second[1] - first[1] * second[0],
            ];
            let area = across.iter().map(|side| side * side).sum::<f64>().sqrt();
            let painted = states(part.paint.color.get(index)).unwrap_or_default();
            let count = painted.len().max(1) as f64;
            if painted.is_empty() {
                *areas.entry(base).or_default() += area;
            }
            for state in painted {
                *areas.entry(if state == 0 { base } else { ColorId(state) }).or_default() += area / count;
            }
        }
    }
    areas.into_iter().max_by(|first, second| first.1.total_cmp(&second.1)).map(|(color, _)| color)
}

impl Compiler<'_> {
    pub fn reinforce(&mut self, operation: &Value) -> Result<(), Answer> {
        let names = texts(operation, "of");
        let asked: BTreeSet<String> = texts(operation, "spots").into_iter().collect();
        for name in &names {
            let id = self.one_object(name)?;
            for round in 0..MOST_ROUNDS {
                let count = self.reinforce_once(name, &id, &asked, number(operation, "mm"))?;
                if count == 0 && round == 0 {
                    return Err(fail!("nothing_weak", piece = name));
                }
                if count == 0 || !asked.is_empty() {
                    break;
                }
            }
        }
        Ok(())
    }

    fn reinforce_once(&mut self, name: &str, id: &ObjectId, asked: &BTreeSet<String>, width: Option<f64>) -> Result<usize, Answer> {
        let state = self.state()?;
        let object = state.document.objects.get(id).ok_or_else(|| self.missing(name))?;
        let Some((_, placement)) = state.copies(id).next() else { return Err(self.missing(name)) };
        let shape = linear(&placement.transform);
        let own = unturned(&shape).0;
        let Some(report) = known_strength(object, &own) else {
            self.unmeasured = Some(Wanted { object: object.clone(), shape });
            return Err(fail!("cannot_measure"));
        };
        let numbered: Vec<(String, Spot)> =
            spots(&report).into_iter().enumerate().map(|(index, spot)| (format!("w{}", index + 1), spot)).collect();
        if let Some(unknown) = asked.iter().find(|asked| numbered.iter().all(|(name, _)| name != *asked)) {
            return Err(self.wrong(unknown));
        }
        let is_wanted = |(name, spot): &&(String, Spot)| {
            if asked.is_empty() { matches!(spot, Spot::Joint(_)) && spot.is_weak() } else { asked.contains(name) }
        };
        let mut count = 0;
        for (spot_name, spot) in numbered.iter().filter(is_wanted) {
            let Some((path, normal)) = spot.path() else { return Err(fail!("cannot_reinforce", spot = spot_name)) };
            let width = width.unwrap_or(normal).clamp(0.5, MOST_BRACE);
            self.add_brace(object, &own, (&path, width), spot.center(), report.low[2])?;
            count += 1;
        }
        Ok(count)
    }

    fn add_brace(
        &mut self,
        object: &Object,
        shape: &Linear,
        (path, width): (&[Point], f64),
        center: Point,
        floor: f64,
    ) -> Result<(), Answer> {
        let (mut vertices, triangles) = brace(path, width).ok_or_else(|| fail!("invalid_shape"))?;
        vertices.iter_mut().for_each(|vertex| vertex[2] = vertex[2].max(floor as f32));
        let inverse = shape_change(&transform(shape, [0.0; 3]), &Transform::IDENTITY).ok_or_else(|| fail!("invalid_shape"))?;
        let color = color_near(object, shape, center, width).filter(|color| *color != object.color);
        let part = Part {
            id: PartId(String::new()),
            name: say!("part.reinforcement"),
            kind: PartKind::Normal,
            mesh: Arc::new(Mesh { vertices, triangles }),
            paint: Arc::new(PartPaint::default()),
            transform: transform(&inverse, [0.0; 3]),
            color,
            overrides: Settings::new(),
            source: None,
        };
        self.push(Command::AddPart {
            name: None,
            object: object_target(&object.id),
            part: Box::new(part),
            colors: color.into_iter().collect(),
        });
        Ok(())
    }
}
