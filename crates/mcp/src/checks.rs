use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use slicer_editor::Command;
use slicer_model::{ColorId, Mesh, Object, ObjectId, PartKind, PartPaint, PlacementId, Plate, PlateId, SettingValue, Transform};
use slicer_paint::{Cleanup, Surface, canvas, clean};
use slicer_strength::{Point, Risk};

use crate::bounds::{Linear, apply, linear, translation};
use crate::happening::Spot;
use crate::strength::strength_of;
use crate::tools::compile::Compiler;
use crate::tools::strength::weak_joints;
use crate::workspace::Workspace;

const MOST_WEAK: usize = 3;
const LEAST_SPECKS: usize = 3;
const FOOT: f64 = 0.3;
const LEAST_FOOT: f64 = 0.02;
const EDGE: f64 = 0.08;
const AS_IT_IS: Linear = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
const FRONT: Point = [0.0, -1.0, 0.0];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Doubt {
    Thin { width: f64, needed: f64, is_neck: bool },
    Specks { count: usize, largest: f64 },
    Falls { foot: f64, needed: f64, is_aside: bool },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Check {
    pub doubt: Doubt,
    pub spot: Point,
    pub from: Point,
}

impl Check {
    pub fn key(&self) -> &'static str {
        match self.doubt {
            Doubt::Thin { is_neck: true, .. } => "model_thin_neck",
            Doubt::Thin { .. } => "model_thin_joint",
            Doubt::Specks { .. } => "model_specks",
            Doubt::Falls { .. } => "model_falls",
        }
    }

    pub fn content(&self) -> String {
        let place = self.spot.map(|value| value.round() as i64);
        match self.doubt {
            Doubt::Thin { width, .. } => format!("{:.1} at {place:?}", width),
            Doubt::Specks { count, .. } => format!("{count}"),
            Doubt::Falls { foot, .. } => format!("{foot:.0}"),
        }
    }
}

fn bounds(mesh: &Mesh) -> Option<[Point; 2]> {
    mesh.vertices.iter().map(|vertex| vertex.map(f64::from)).fold(None, |bounds: Option<[Point; 2]>, point| {
        let [low, high] = bounds.unwrap_or([point; 2]);
        Some([std::array::from_fn(|axis| low[axis].min(point[axis])), std::array::from_fn(|axis| high[axis].max(point[axis]))])
    })
}

fn side_of(spot: Point, [low, high]: [Point; 2]) -> Point {
    let away = [0, 1].map(|axis| spot[axis] - (low[axis] + high[axis]) / 2.0);
    let length = away[0].hypot(away[1]);
    if length < EDGE * (high[0] - low[0]).max(high[1] - low[1]) { FRONT } else { [away[0] / length, away[1] / length, 0.0] }
}

fn stands(mesh: &Mesh, [low, high]: [Point; 2]) -> Option<Check> {
    let point = |index: u32| mesh.vertices[index as usize].map(f64::from);
    let (mut foot, mut middle, mut volume) = (0.0, [0.0; 2], 0.0);
    let (mut near, mut far) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
    for triangle in &mesh.triangles {
        let [a, b, c] = triangle.map(point);
        let flat = ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])) / 2.0;
        let under = -flat * ((a[2] + b[2] + c[2]) / 3.0 - low[2]);
        volume -= under;
        (0..2).for_each(|axis| middle[axis] -= under * (a[axis] + b[axis] + c[axis]) / 3.0);
        if flat < 0.0 && [a, b, c].iter().all(|corner| corner[2] - low[2] < FOOT) {
            foot -= flat;
            for corner in [a, b, c] {
                (0..2).for_each(|axis| (near[axis], far[axis]) = (near[axis].min(corner[axis]), far[axis].max(corner[axis])));
            }
        }
    }
    if volume.abs() < 1e-6 {
        return None;
    }
    let middle = middle.map(|value| value / volume);
    let needed = LEAST_FOOT * (high[2] - low[2]).powi(2);
    let is_aside = foot > 0.0 && (0..2).any(|axis| {
        let margin = EDGE * (far[axis] - near[axis]);
        middle[axis] < near[axis] + margin || middle[axis] > far[axis] - margin
    });
    let spot = if foot > 0.0 { [(near[0] + far[0]) / 2.0, (near[1] + far[1]) / 2.0, low[2]] } else { [middle[0], middle[1], low[2]] };
    (foot < needed || is_aside).then_some(Check { doubt: Doubt::Falls { foot, needed, is_aside }, spot, from: FRONT })
}

fn specks(object: &Object, box_of: [Point; 2]) -> Option<Check> {
    let part = object.parts.first()?;
    if part.paint.color.is_empty() {
        return None;
    }
    let surface = Surface::new(&part.mesh);
    let found = clean(&surface, &canvas::read(&surface, &part.paint.color), &Cleanup { smooth: 0.0, ..Cleanup::default() }).specks;
    let largest = found.iter().max_by(|a, b| a.area.total_cmp(&b.area)).filter(|_| found.len() >= LEAST_SPECKS)?;
    let spot = largest.center.map(f64::from);
    Some(Check { doubt: Doubt::Specks { count: found.len(), largest: f64::from(largest.area) }, spot, from: side_of(spot, box_of) })
}

pub fn measure(object: &Object, stop: &AtomicBool) -> Vec<Check> {
    let Some(part) = object.parts.iter().find(|part| part.kind == PartKind::Normal) else { return Vec::new() };
    let Some(box_of) = bounds(&part.mesh) else { return Vec::new() };
    let mut checks = Vec::new();
    if let Some(report) = strength_of(object, &AS_IT_IS, stop) {
        let mut weak: Vec<_> = report.joints.iter().filter(|joint| joint.risk() < Risk::Doubtful).collect();
        weak.sort_by(|a, b| (a.width / a.needed()).total_cmp(&(b.width / b.needed())));
        checks.extend(weak.into_iter().take(MOST_WEAK).map(|joint| Check {
            doubt: Doubt::Thin { width: joint.width, needed: joint.needed(), is_neck: joint.is_neck },
            spot: joint.center,
            from: side_of(joint.center, box_of),
        }));
    }
    if !stop.load(Ordering::Relaxed) {
        checks.extend(stands(&part.mesh, box_of));
        checks.extend(specks(object, box_of));
    }
    checks
}

pub(crate) struct Known {
    tab: String,
    object: ObjectId,
    mesh: Arc<Mesh>,
    paint: Arc<PartPaint>,
    parts: usize,
    checks: Vec<Check>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct OpenCheck {
    pub id: String,
    pub plate: PlateId,
    pub piece: PlacementId,
    pub object: ObjectId,
    pub check: Check,
    pub spot: Spot,
    pub is_accepted: bool,
}

fn is_still_so(known: &Known, object: &Object, check: &Check) -> bool {
    let Some(part) = object.parts.first().filter(|part| Arc::ptr_eq(&part.mesh, &known.mesh)) else { return false };
    match check.doubt {
        Doubt::Thin { .. } => object.parts.len() == known.parts,
        Doubt::Specks { .. } => Arc::ptr_eq(&part.paint, &known.paint),
        Doubt::Falls { .. } => !object.overrides.contains_key("brim_type"),
    }
}

impl Workspace {
    pub(crate) fn keep_checks(&mut self, position: usize, pieces: &[PlacementId], checks: Vec<Check>) {
        let tab = &self.tabs[position];
        let document = tab.editor.document();
        let placed = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| pieces.contains(&placement.id));
        let Some(object) = placed.and_then(|placement| document.objects.get(&placement.object)) else { return };
        let Some(part) = object.parts.first().filter(|_| !checks.is_empty()) else { return };
        let known = Known { tab: tab.id.clone(), object: object.id.clone(), mesh: part.mesh.clone(), paint: part.paint.clone(), parts: object.parts.len(), checks };
        self.checks.retain(|old| (&old.tab, &old.object) != (&known.tab, &known.object));
        self.checks.push(known);
        let open: Vec<&String> = self.tabs.iter().map(|tab| &tab.id).collect();
        self.checks.retain(|known| open.contains(&&known.tab));
    }

    pub fn check_pieces(&mut self, tab: &str) {
        let Some(position) = self.tabs.iter().position(|own| own.id == tab) else { return };
        let document = self.tabs[position].editor.document().clone();
        self.checks.retain(|known| known.tab != tab);
        for (id, object) in &document.objects {
            let Some(piece) = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == *id) else { continue };
            self.keep_checks(position, std::slice::from_ref(&piece.id), measure(object, &AtomicBool::new(false)));
        }
    }

    pub fn measured_again(&mut self, tab: &str, fixed: &OpenCheck, checks: Vec<Check>) -> Option<Check> {
        const NEAR: f64 = 5.0;
        let position = self.tabs.iter().position(|own| own.id == tab)?;
        self.keep_checks(position, std::slice::from_ref(&fixed.piece), checks);
        let is_same = |open: &OpenCheck| {
            let away = (0..3).map(|axis| (open.check.spot[axis] - fixed.check.spot[axis]).powi(2)).sum::<f64>().sqrt();
            open.object == fixed.object && open.check.key() == fixed.check.key() && (away < NEAR || !matches!(open.check.doubt, Doubt::Thin { .. }))
        };
        self.checks(tab).iter().find(|open| is_same(open)).map(|open| open.check)
    }

    pub fn checks(&self, tab: &str) -> Vec<OpenCheck> {
        let Some(own) = self.tabs.iter().find(|own| own.id == tab) else { return Vec::new() };
        let document = own.editor.document();
        let mut found = Vec::new();
        for (index, known) in self.checks.iter().enumerate().filter(|(_, known)| known.tab == tab) {
            let Some(object) = document.objects.get(&known.object) else { continue };
            let on_plate = |plate: &'_ Plate| plate.placements.iter().find(|placement| placement.object == known.object).cloned();
            let Some((plate, placement)) = document.plates.iter().find_map(|plate| Some((plate, on_plate(plate)?))) else { continue };
            for (at, check) in known.checks.iter().enumerate().filter(|(_, check)| is_still_so(known, object, check)) {
                let through = |point: Point, by: &Transform| {
                    let turned = apply(point, &linear(by));
                    std::array::from_fn(|axis| turned[axis] + translation(by)[axis])
                };
                let spot = Spot { piece: placement.id.clone(), point: through(through(check.spot, &object.parts[0].transform), &placement.transform), from: Some(apply(check.from, &linear(&placement.transform))) };
                found.push(OpenCheck {
                    id: format!("k{}", (index + 1) * 10 + at),
                    plate: plate.id.clone(),
                    piece: placement.id.clone(),
                    object: known.object.clone(),
                    check: *check,
                    spot,
                    is_accepted: plate.has_accepted(check.key(), &check.content()),
                });
            }
        }
        found
    }

    pub fn fix_of(&mut self, tab: &str, open: &OpenCheck) -> Option<Vec<Command>> {
        let position = self.tabs.iter().position(|own| own.id == tab)?;
        let document = self.tabs[position].editor.document();
        let object = document.objects.get(&open.object)?;
        match open.check.doubt {
            Doubt::Thin { .. } => {
                let weak = weak_joints(object)?;
                let Workspace { tabs, machines, measures, .. } = self;
                let tab = &mut tabs[position];
                let (name, base) = (tab.aliases.object(&open.object), tab.editor.revision());
                let mut compiler = Compiler::new(tab, machines, measures, String::new(), base);
                compiler.reinforce(&json!({"of": [name], "spots": weak})).ok()?;
                Some(compiler.commands)
            }
            Doubt::Specks { .. } => {
                let part = object.parts.first()?;
                let surface = Surface::new(&part.mesh);
                let before = canvas::read(&surface, &part.paint.color);
                let cleaned = clean(&surface, &before, &Cleanup::default());
                let color = canvas::write(&surface, &cleaned.shades, &before, &part.paint.color);
                let paint = Arc::new(PartPaint { color, ..(*part.paint).clone() });
                let colors = cleaned.shades.iter().flatten().filter(|shade| **shade > 0).map(|shade| ColorId(*shade)).collect();
                Some(vec![Command::ApplyPaint { object: open.object.clone().into(), part: part.id.clone().into(), paint, colors }])
            }
            Doubt::Falls { .. } => {
                let set = [("brim_type", "outer_only"), ("brim_width", "5"), ("brim_object_gap", "0.1")];
                let set = set.map(|(key, value)| (key.to_owned(), SettingValue::One(value.to_owned())));
                Some(vec![Command::ChangeOverrides { object: open.object.clone().into(), part: None, set: set.into(), reset: Default::default() }])
            }
        }
    }
}

pub(crate) fn described(open: &[OpenCheck]) -> Value {
    let one = |open: &OpenCheck| {
        let round = crate::tools::round;
        let (what, fix) = match open.check.doubt {
            Doubt::Thin { width, needed, is_neck } => (json!({"check": if is_neck { "thin_neck" } else { "thin_joint" }, "width_mm": round(width), "needs_mm": round(needed)}), "edit reinforce"),
            Doubt::Specks { count, largest } => (json!({"check": "specks_too_small_to_print", "count": count, "largest_mm2": round(largest)}), "paint clean"),
            Doubt::Falls { foot, needed, is_aside } => (json!({"check": "may_fall", "foot_mm2": round(foot), "needs_mm2": round(needed), "leans_out": is_aside}), "edit settings: brim"),
        };
        let mut own = json!({"id": open.id, "fix": fix});
        own.as_object_mut().into_iter().for_each(|own| own.extend(what.as_object().cloned().unwrap_or_default()));
        own
    };
    let open: Vec<Value> = open.iter().filter(|open| !open.is_accepted).map(one).collect();
    if open.is_empty() { Value::Null } else { json!(open) }
}

#[cfg(test)]
mod tests {
    use slicer_model::{Part, PartId, Settings};

    use super::*;

    fn block(mesh: &mut Mesh, low: [f32; 3], high: [f32; 3]) {
        let start = mesh.vertices.len() as u32;
        mesh.vertices.extend((0..8).map(|corner| std::array::from_fn(|axis| if corner >> axis & 1 == 0 { low[axis] } else { high[axis] })));
        let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
        mesh.triangles.extend(sides.into_iter().flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]).map(|triangle| triangle.map(|corner| start + corner)));
    }

    fn object(blocks: &[([f32; 3], [f32; 3])], paint: PartPaint) -> Object {
        let mut mesh = Mesh::default();
        blocks.iter().for_each(|(low, high)| block(&mut mesh, *low, *high));
        let part = Part { id: PartId("a".into()), name: String::new(), kind: PartKind::Normal, mesh: Arc::new(mesh), paint: Arc::new(paint), transform: Transform::IDENTITY, color: None, overrides: Settings::new(), source: None };
        Object { id: ObjectId("o".into()), name: String::new(), color: ColorId(1), parts: vec![part], overrides: Settings::new(), reserved_colors: Default::default(), source: None }
    }

    fn found(object: &Object) -> Vec<Check> {
        measure(object, &AtomicBool::new(false))
    }

    #[test]
    fn a_sturdy_piece_has_nothing_to_check() {
        assert_eq!(found(&object(&[([-10.0, -10.0, 0.0], [10.0, 10.0, 40.0])], PartPaint::default())), []);
    }

    #[test]
    fn a_thin_neck_is_found_where_it_is() {
        let figure = object(&[([-9.0, -9.0, 0.0], [9.0, 9.0, 25.0]), ([-1.0, -1.0, 24.0], [1.0, 1.0, 31.0]), ([-10.0, -10.0, 30.0], [10.0, 10.0, 50.0])], PartPaint::default());
        let checks = found(&figure);
        let thin = checks.iter().find(|check| matches!(check.doubt, Doubt::Thin { .. })).expect("the neck");
        let Doubt::Thin { width, needed, .. } = thin.doubt else { unreachable!() };
        assert!((width - 2.0).abs() < 0.6 && needed >= 3.0 && (24.0..32.0).contains(&thin.spot[2]), "{thin:?}");
        assert_eq!(thin.from, FRONT);
    }

    #[test]
    fn a_figure_on_a_point_or_leaning_out_falls() {
        let falls = |blocks: &[([f32; 3], [f32; 3])]| found(&object(blocks, PartPaint::default())).into_iter().find_map(|check| if let Doubt::Falls { is_aside, .. } = check.doubt { Some(is_aside) } else { None });
        assert_eq!(falls(&[([-2.0, -2.0, 0.0], [2.0, 2.0, 10.0]), ([-10.0, -10.0, 9.0], [10.0, 10.0, 60.0])]), Some(false));
        assert_eq!(falls(&[([-6.0, -6.0, 0.0], [6.0, 6.0, 12.0]), ([0.0, -6.0, 11.0], [40.0, 6.0, 40.0])]), Some(true));
    }

    #[test]
    fn many_tiny_dots_are_told_once_and_one_is_not() {
        let mut mesh = Mesh::default();
        const SIDE: u32 = 60;
        mesh.vertices.extend((0..=SIDE).flat_map(|y| (0..=SIDE).map(move |x| [x as f32 * 0.4, y as f32 * 0.4, 0.0])));
        let at = |x: u32, y: u32| y * (SIDE + 1) + x;
        mesh.triangles.extend((0..SIDE).flat_map(|y| (0..SIDE).flat_map(move |x| [[at(x, y), at(x + 1, y), at(x + 1, y + 1)], [at(x, y), at(x + 1, y + 1), at(x, y + 1)]])));
        let painted = |dots: &[(u32, u32)]| {
            let mut paint = PartPaint::default();
            dots.iter().for_each(|(x, y)| paint.color.set(((y * SIDE + x) * 2) as usize, &canvas::tree(0, |_| 2)));
            let mut piece = object(&[], paint);
            piece.parts[0].mesh = Arc::new(mesh.clone());
            specks(&piece, [[0.0; 3], [24.0, 24.0, 0.0]])
        };
        assert_eq!(painted(&[(10, 10)]), None);
        let many = painted(&[(10, 10), (30, 12), (44, 40), (8, 50)]).expect("dots");
        assert!(matches!(many.doubt, Doubt::Specks { count: 4, largest } if largest < 0.5), "{many:?}");
    }
}
