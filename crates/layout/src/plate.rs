use std::collections::{BTreeMap, BTreeSet};

use slicer_editor::{Command, MemberPositions, MissingPlacements, Section, effective};
use slicer_model::{Document, Full, Machine, Object, ObjectId, Placement, PlacementId, Plate, PlateId, SettingValue, Settings, Transform, Unit, UnitId};

use crate::outline::{CIRCLE, Outline, Outlines, Seen, linear, multiply};
use crate::tower::Body;
use crate::pack::{Effort, Ground, Kind, Obstacle, Place, pack};

const EDGE: f64 = 4.0;
const TIGHT: f64 = 2.0;
const TIGHT_TOWER: f64 = 4.0;
const USUAL_BED: f64 = 256.0;
const SLACK: f64 = 0.15;
const GAP: f64 = 4.0;
const SUPPORT_SPREAD: f64 = 2.5;
const SUPPORT_EDGE: f64 = 5.5;
const USUAL_SUPPORT_FOOT: f64 = 2.0;
const COMFORTABLE: u32 = 100;
const SUPPORT_COLORS: [&str; 2] = ["support_filament", "support_interface_filament"];
const TOWER_BRIM: f64 = 3.0;
const TOWER_EDGE: f64 = 1.0;
const USUAL_TOWER: [f64; 2] = [15.0, 220.0];
const LEAST_CHANGES: usize = 2;
const TOWER_LINES: f64 = 1.25;
const RIB_WIDTH: f64 = 8.0;
const MOST: usize = 500;
const MOST_AT_ONCE: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Problem {
    UnknownUnit,
    UnknownBed(PlateId),
    NotOnAPlate,
    MembersOnMixedPlates,
    BrokenShape(ObjectId),
    DoesNotFit,
    NoPlaceForTower(PlateId),
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlateFilling {
    pub plate: PlateId,
    pub tower: Option<[f64; 2]>,
    pub pieces: Vec<(ObjectId, Vec<Transform>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Filling {
    pub unit: UnitId,
    pub count: u32,
    pub plates: Vec<PlateFilling>,
    pub on: Vec<PlateId>,
    pub full: Full,
}

fn first(value: &SettingValue) -> &str {
    match value {
        SettingValue::One(text) => text,
        SettingValue::Many(texts) => texts.first().map_or("", String::as_str),
    }
}

fn corners(value: &SettingValue) -> Vec<[f64; 2]> {
    let texts: Vec<&str> = match value {
        SettingValue::One(text) => text.split(',').collect(),
        SettingValue::Many(texts) => texts.iter().map(String::as_str).collect(),
    };
    let point = |text: &str| text.trim().split_once('x').and_then(|(x, y)| Some([x.parse().ok()?, y.parse().ok()?]));
    texts.into_iter().filter_map(point).filter(|point: &[f64; 2]| point.iter().all(|value| value.is_finite())).collect()
}

pub(crate) struct Reader<'a> {
    pub(crate) document: &'a Document,
    pub(crate) plate: &'a Plate,
}

impl<'a> Reader<'a> {
    fn process(&self, object: Option<&'a Object>, key: &str) -> Option<&'a str> {
        let own = object.and_then(|object| object.overrides.get(key));
        own.or_else(|| effective(&self.document.profiles, &self.plate.settings.process, key)).map(first)
    }

    fn number(&self, object: Option<&'a Object>, key: &str) -> Option<f64> {
        self.process(object, key)?.trim_end_matches('%').parse().ok().filter(|value: &f64| value.is_finite())
    }

    fn is_on(&self, object: Option<&'a Object>, key: &str) -> bool {
        matches!(self.process(object, key), Some("1" | "true"))
    }

    fn printer(&self, key: &str) -> Option<&'a SettingValue> {
        effective(&self.document.profiles, &self.plate.settings.printer, key)
    }

    pub(crate) fn bed(&self, machines: &[Machine]) -> Option<[f64; 2]> {
        if let Some(machine) = machines.iter().find(|machine| Some(&machine.id) == self.plate.machine.as_ref()) {
            return Some([f64::from(machine.bed[0]), f64::from(machine.bed[1])]);
        }
        let points = self.printer("printable_area").map(corners).unwrap_or_default();
        let side = |axis: usize| points.iter().map(|point| point[axis]).fold(0.0, f64::max);
        let area = Some([side(0), side(1)]).filter(|sides| sides.iter().all(|side| (10.0..=2000.0).contains(side)));
        let model = self.printer("printer_model").map(first);
        let same = || machines.iter().find(|machine| model == Some(machine.printer_model.as_str()));
        area.or_else(|| same().map(|machine| [f64::from(machine.bed[0]), f64::from(machine.bed[1])])).or(Some([USUAL_BED; 2]))
    }

    pub(crate) fn excluded(&self) -> Option<Outline> {
        let points = self.printer("bed_exclude_area").map(corners)?;
        let outline = Outline::around(&points);
        (points.len() >= 3 && outline.area() > 1.0).then_some(outline)
    }

    fn colors(&self) -> usize {
        let mapped = self.plate.placements.iter().flat_map(|placement| placement.color_map.values());
        let mut used: BTreeSet<usize> = mapped.chain(&self.plate.reserved_slots).map(|slot| usize::from(slot.0)).collect();
        let objects = self.plate.placements.iter().filter_map(|placement| self.document.objects.get(&placement.object));
        if objects.into_iter().any(|object| self.is_on(Some(object), "enable_support")) {
            let slots = SUPPORT_COLORS.into_iter().filter_map(|key| self.number(None, key)).filter(|slot| *slot >= 1.0);
            used.extend(slots.map(|slot| slot as usize - 1));
        }
        used.len()
    }

    pub(crate) fn tower(&self) -> Option<Body> {
        self.tower_for(self.colors())
    }

    pub(crate) fn has_colors_by_setting(&self) -> bool {
        self.is_on(None, "enable_support") && SUPPORT_COLORS.into_iter().any(|key| self.number(None, key).is_some_and(|slot| slot > 0.0))
    }

    pub(crate) fn tower_for(&self, colors: usize) -> Option<Body> {
        if self.colors() < 2 || !self.is_on(None, "enable_prime_tower") {
            return None;
        }
        let width = self.number(None, "prime_tower_width")?.clamp(5.0, 200.0);
        let layer = self.number(None, "layer_height").filter(|layer| *layer > 0.01).unwrap_or(0.2);
        let volume = self.number(None, "prime_volume").unwrap_or(45.0).max(0.0);
        let depth = colors.saturating_sub(1).max(LEAST_CHANGES) as f64 * volume / layer / width * TOWER_LINES;
        let brim = self.number(None, "prime_tower_brim_width").filter(|brim| *brim >= 0.0).unwrap_or(TOWER_BRIM);
        let has_ribs = self.process(None, "wipe_tower_wall_type").is_none_or(|kind| kind == "rib");
        let either = |first: &str, second: &str| self.number(None, first).or_else(|| self.number(None, second));
        let rib = either("wipe_tower_rib_width", "prime_tower_rib_width").unwrap_or(RIB_WIDTH).clamp(0.0, 40.0) / 2.0;
        let longer = either("wipe_tower_extra_rib_length", "prime_tower_extra_rib_length").unwrap_or(0.0).clamp(0.0, 100.0);
        let diagonal = width.hypot(depth);
        let ribs = if has_ribs { [rib * depth + longer * width, rib * width + longer * depth].map(|by| by / diagonal) } else { [0.0; 2] };
        let at = [self.number(None, "wipe_tower_x").unwrap_or(USUAL_TOWER[0]), self.number(None, "wipe_tower_y").unwrap_or(USUAL_TOWER[1])];
        Some(Body { at, core: [width, depth.min(200.0)], over: ribs.map(|by| by + brim), brim })
    }

    fn needed(&self, object: &'a Object, seen: &Seen, is_tight: bool) -> Outline {
        let [brim, raft, supports] = self.growth(object, seen.needs_support());
        let supports = if is_tight { 0.0 } else { supports };
        let outline = seen.outline.grown(raft).join(&seen.foot.grown(brim));
        if supports > 0.0 { outline.join(&seen.hanging.grown(supports)) } else { outline }
    }

    pub(crate) fn support_foot(&self, object: &'a Object, seen: &Seen) -> Option<f64> {
        let has_supports = self.growth(object, seen.needs_support())[2] > 0.0;
        let foot = self.number(Some(object), "raft_first_layer_expansion").filter(|by| *by >= 0.0).unwrap_or(USUAL_SUPPORT_FOOT);
        has_supports.then(|| foot.min(60.0))
    }

    fn growth(&self, object: &'a Object, overhangs: bool) -> [f64; 3] {
        let object = Some(object);
        let brim = match self.process(object, "brim_type") {
            None | Some("no_brim" | "auto_brim" | "inner_only") => 0.0,
            Some(_) => self.number(object, "brim_width").unwrap_or(0.0) + self.number(object, "brim_object_gap").unwrap_or(0.0),
        };
        let raft = match self.number(object, "raft_layers") {
            Some(layers) if layers > 0.0 => self.number(object, "raft_first_layer_expansion").filter(|by| *by >= 0.0).unwrap_or(2.0),
            _ => 0.0,
        };
        let supports = if overhangs && self.is_on(object, "enable_support") {
            self.number(object, "tree_support_brim_width").unwrap_or(0.0).max(SUPPORT_SPREAD)
        } else {
            0.0
        };
        [brim, raft, supports].map(|by| by.clamp(0.0, 60.0))
    }
}

pub fn towers(document: &Document, plate: &Plate) -> Option<([f64; 2], [f64; 2])> {
    let tower = Reader { document, plate }.tower()?;
    Some((std::array::from_fn(|axis| tower.at[axis] - tower.over[axis]), tower.size()))
}

#[derive(Clone, Copy)]
struct Member<'a> {
    object: &'a Object,
    quantity: usize,
    shape: [f64; 9],
    height: f64,
    outline: Outline,
    supports: Supports,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Supports {
    is_there: bool,
    wider_foot: f64,
}

impl Supports {
    fn of(members: &[Member]) -> Self {
        members.iter().fold(Self::default(), |all, member| Self {
            is_there: all.is_there || member.supports.is_there,
            wider_foot: all.wider_foot.max(member.supports.wider_foot),
        })
    }
}

impl Member<'_> {
    fn transform(&self, place: Place, shift: [f64; 2]) -> Transform {
        let shape = if place.steps == 0 { self.shape } else { multiply(&self.shape, &turn(place.steps)) };
        let at = [place.at[0] + shift[0], place.at[1] + shift[1], self.height];
        Transform(std::array::from_fn(|index| if index < 9 { shape[index] } else { at[index - 9] }))
    }
}

fn member<'a>(reader: &Reader<'a>, outlines: Outlines, object: &'a Object, quantity: usize, is_tight: bool) -> Result<Member<'a>, Problem> {
    let own = || reader.plate.placements.iter().filter(|placement| placement.object == object.id);
    let elsewhere = || reader.document.plates.iter().flat_map(|plate| &plate.placements).chain(&reader.document.unplaced);
    let copy = own().next().or_else(|| elsewhere().find(|placement| placement.object == object.id)).ok_or(Problem::NotOnAPlate)?;
    let shape = linear(&copy.transform);
    let seen = outlines.object(object, &shape).ok_or_else(|| Problem::BrokenShape(object.id.clone()))?;
    let outline = reader.needed(object, &seen, is_tight);
    let is_there = reader.growth(object, seen.needs_support())[2] > 0.0;
    let foot = reader.number(Some(object), "raft_first_layer_expansion").unwrap_or(0.0).clamp(0.0, 60.0);
    let supports = Supports { is_there, wider_foot: if is_there { (foot - USUAL_SUPPORT_FOOT).max(0.0) } else { 0.0 } };
    Ok(Member { supports, object, quantity, shape, height: copy.transform.0[11], outline })
}

fn turn(steps: usize) -> [f64; 9] {
    let [cosine, sine] = CIRCLE[steps % CIRCLE.len()];
    [cosine, sine, 0.0, -sine, cosine, 0.0, 0.0, 0.0, 1.0]
}

fn arrange(reader: &Reader, machines: &[Machine], outlines: Outlines, members: &[Member], full: Full, most: usize, effort: Effort) -> Result<(usize, PlateFilling), Problem> {
    let plate = reader.plate;
    let bed = reader.bed(machines).ok_or_else(|| Problem::UnknownBed(plate.id.clone()))?;
    let fixed = fixed(reader, outlines, full.is_tight, |object| members.iter().any(|member| member.object.id == *object));
    let kinds: Vec<Kind> = members.iter().map(|member| Kind { outline: member.outline, quantity: member.quantity }).collect();
    let supports = Supports::of(members);
    let (gap, edge) = distances(full, supports);
    let attempt = |tower: Option<Outline>, effort: Effort| {
        let tower = tower.map(|outline| outline.grown(f64::from(full.extra_gap_tenths) / 5.0 + tower_margin(full, supports)));
        let obstacles = fixed.iter().cloned().chain(tower.map(|outline| Obstacle { outline })).collect();
        let ground = Ground { low: [edge; 2], high: bed.map(|side| side - edge), obstacles, gap };
        (pack(&ground, &kinds, most, effort), ground)
    };
    let (((count, places), ground), at) = match reader.tower() {
        None => (attempt(None, effort), None),
        Some(tower) => {
            let [[left, right], [front, back]] = [0, 1].map(|axis| tower.limits(axis, bed, TOWER_EDGE));
            let corners = [[right, front], [right, back], [left, back], [left, front]];
            let is_usable = |at: &[f64; 2]| {
                let outline = tower.outline(*at);
                let is_inside = outline.left() <= 0.0 && outline.front() <= 0.0 && outline.right() <= bed[0] && outline.back() <= bed[1];
                let is_free = fixed.iter().all(|obstacle| {
                    let here = Place { at: [0.0; 2], steps: 0 };
                    crate::pack::is_separate((&obstacle.outline, here), (&outline, here), 1.0)
                });
                is_inside && is_free
            };
            let choices: Vec<[f64; 2]> = std::iter::once(tower.at).chain(corners).filter(is_usable).collect();
            let choices = if choices.is_empty() { vec![tower.at] } else { choices };
            let mut best = None;
            let glance = if effort == Effort::Best || choices.len() == 1 { effort } else { Effort::Glance };
            for at in choices {
                let found = attempt(Some(tower.outline(at)), glance);
                let is_better = best.as_ref().is_none_or(|(known, _): &(((usize, _), _), _)| found.0.0 > known.0.0);
                if is_better {
                    best = Some((found, (at != tower.at).then_some(at)));
                }
            }
            let (found, moved) = best.ok_or(Problem::DoesNotFit)?;
            if glance == effort { (found, moved) } else { (attempt(Some(tower.outline(moved.unwrap_or(tower.at))), effort), moved) }
        }
    };
    let mut shift = [0.0; 2];
    if ground.obstacles.is_empty() && count > 0 {
        for (axis, (low, high)) in [(Outline::left as fn(&Outline) -> f64, Outline::right as fn(&Outline) -> f64), (Outline::front, Outline::back)].into_iter().enumerate() {
            let ends = members.iter().zip(&places).flat_map(|(member, places)| {
                places.iter().map(move |place| {
                    let own = member.outline.turned(place.steps);
                    [place.at[axis] - low(&own), place.at[axis] + high(&own)]
                })
            });
            let [from, to] = ends.fold([f64::INFINITY, f64::NEG_INFINITY], |all, own| [all[0].min(own[0]), all[1].max(own[1])]);
            shift[axis] = (bed[axis] - from - to) / 2.0;
        }
    }
    let pieces = members.iter().zip(places).map(|(member, places)| {
        let transform = |place: Place| member.transform(place, shift);
        (member.object.id.clone(), places.into_iter().map(transform).collect())
    });
    let filling = PlateFilling { plate: plate.id.clone(), tower: at, pieces: pieces.collect() };
    Ok((count, filling))
}

fn fill_plate(reader: &Reader, machines: &[Machine], outlines: Outlines, members: &[Member], full: Full, most: usize, effort: Effort) -> Result<(usize, PlateFilling), Problem> {
    let (mut count, mut filling) = arrange(reader, machines, outlines, members, full, most, effort)?;
    while effort == Effort::Best && count < most.min(MOST_AT_ONCE) {
        let together: Vec<Member> = members.iter().map(|member| Member { quantity: member.quantity * (count + 1), ..*member }).collect();
        let (one, more) = arrange(reader, machines, outlines, &together, full, 1, effort)?;
        if one == 0 {
            break;
        }
        (count, filling) = (count + 1, more);
    }
    let bed = reader.bed(machines).ok_or_else(|| Problem::UnknownBed(reader.plate.id.clone()))?;
    let standing = standing(reader, outlines, members, full, bed, most, effort);
    Ok(standing.filter(|(known, _)| *known > count).unwrap_or((count, filling)))
}

pub(crate) fn levels(extra: u32) -> [Full; 2] {
    [Full { extra_gap_tenths: extra, is_tight: false }, Full { extra_gap_tenths: extra + Full::SNUG.extra_gap_tenths, is_tight: true }]
}

fn support_edge(full: Full, supports: Supports) -> f64 {
    match full.extra_gap_tenths {
        0 => 0.0,
        1 => SUPPORT_EDGE + supports.wider_foot,
        _ => SUPPORT_EDGE + SUPPORT_SPREAD + supports.wider_foot,
    }
}

fn tower_margin(full: Full, supports: Supports) -> f64 {
    if full.is_tight && supports.is_there { TIGHT_TOWER } else { 0.0 }
}

fn distances(full: Full, supports: Supports) -> (f64, f64) {
    let extra = f64::from(full.extra_gap_tenths) / 10.0;
    match (full.is_tight, supports.is_there) {
        (true, true) => (GAP + extra, EDGE + support_edge(full, supports) + extra),
        (true, false) => (TIGHT + extra, TIGHT + extra),
        (false, true) => (GAP + extra, EDGE + SUPPORT_EDGE + supports.wider_foot + extra),
        (false, false) => (GAP + extra, EDGE + extra),
    }
}

fn fixed(reader: &Reader, outlines: Outlines, is_tight: bool, is_moving: impl Fn(&ObjectId) -> bool) -> Vec<Obstacle> {
    let mut fixed: Vec<Obstacle> = reader.excluded().into_iter().map(|outline| Obstacle { outline: outline.grown(-GAP / 2.0) }).collect();
    for placement in reader.plate.placements.iter().filter(|placement| !is_moving(&placement.object)) {
        fixed.extend(stands(reader, outlines, placement, is_tight).map(|outline| Obstacle { outline }));
    }
    fixed
}

pub(crate) fn standing_outlines(reader: &Reader) -> Vec<Outline> {
    fixed(reader, Outlines, true, |_| false).into_iter().map(|obstacle| obstacle.outline).collect()
}

fn stands(reader: &Reader, outlines: Outlines, placement: &Placement, is_tight: bool) -> Option<Outline> {
    let object = reader.document.objects.get(&placement.object)?;
    let seen = outlines.object(object, &linear(&placement.transform))?;
    Some(reader.needed(object, &seen, is_tight).moved([placement.transform.0[9], placement.transform.0[10]]))
}

fn standing(reader: &Reader, outlines: Outlines, members: &[Member], full: Full, bed: [f64; 2], most: usize, effort: Effort) -> Option<(usize, PlateFilling)> {
    let own = |member: &Member| reader.plate.placements.iter().filter(|placement| placement.object == member.object.id).collect::<Vec<_>>();
    let copies: Vec<Vec<&Placement>> = members.iter().map(own).collect();
    let units = copies.iter().zip(members).map(|(copies, member)| copies.len() / member.quantity).min()?.min(most);
    let supports = Supports::of(members);
    let is_trusted = effort == Effort::Best && full.extra_gap_tenths == 0;
    let (gap, edge) = distances(Full { is_tight: true, ..full }, if is_trusted { Supports::default() } else { supports });
    let here = Place { at: [0.0; 2], steps: 0 };
    let mut placed = fixed(reader, outlines, true, |object| members.iter().any(|member| member.object.id == *object));
    placed.extend(reader.tower().filter(|_| !is_trusted).map(|tower| Obstacle { outline: tower.outline(tower.at) }));
    for (copies, member) in copies.iter().zip(members) {
        for placement in copies.iter().take(units * member.quantity) {
            let outline = if is_trusted {
                let seen = outlines.object(member.object, &linear(&placement.transform))?;
                seen.outline.moved([placement.transform.0[9], placement.transform.0[10]])
            } else {
                stands(reader, outlines, placement, true)?
            };
            let nearest = [-outline.left(), -outline.front(), bed[0] - outline.right(), bed[1] - outline.back()].map(|side| if side.is_finite() { side } else { -1.0 });
            let is_inside = -outline.left() >= 0.0 && nearest.iter().all(|side| *side >= edge.min(TIGHT + f64::from(full.extra_gap_tenths) / 10.0) - SLACK);
            if !is_inside || !placed.iter().all(|other| crate::pack::is_separate((&other.outline, here), (&outline, here), gap - SLACK)) {
                return None;
            }
            placed.push(Obstacle { outline });
        }
    }
    let mut pieces: Vec<(ObjectId, Vec<Transform>)> = copies
        .iter()
        .zip(members)
        .map(|(copies, member)| (member.object.id.clone(), copies.iter().take(units * member.quantity).map(|placement| placement.transform.clone()).collect()))
        .collect();
    let mut count = units;
    if effort == Effort::Best && units < most {
        let (gap, edge) = distances(full, supports);
        let mut obstacles = fixed(reader, outlines, full.is_tight, |_| false);
        obstacles.extend(reader.tower().map(|tower| Obstacle { outline: tower.outline(tower.at) }));
        let ground = Ground { low: [edge; 2], high: bed.map(|side| side - edge), obstacles, gap };
        let kinds: Vec<Kind> = members.iter().map(|member| Kind { outline: member.outline, quantity: member.quantity }).collect();
        let (more, places) = pack(&ground, &kinds, most - units, Effort::Quick);
        count += more;
        for ((_, transforms), (member, places)) in pieces.iter_mut().zip(members.iter().zip(places)) {
            transforms.extend(places.into_iter().map(|place| member.transform(place, [0.0; 2])));
        }
    }
    Some((count, PlateFilling { plate: reader.plate.id.clone(), tower: None, pieces }))
}

type Group<'a> = (Vec<&'a Plate>, Vec<(&'a Object, usize)>);

fn groups<'a>(document: &'a Document, unit: &Unit, on: &[PlateId]) -> Result<Vec<Group<'a>>, Problem> {
    let mut groups: Vec<Group> = Vec::new();
    for member in &unit.members {
        let object = document.objects.get(&member.object).ok_or(Problem::UnknownUnit)?;
        let holds = |plate: &&Plate| plate.placements.iter().any(|placement| placement.object == object.id);
        let all: Vec<&Plate> = document.plates.iter().filter(holds).collect();
        let asked: Vec<&Plate> = all.iter().copied().filter(|plate| on.contains(&plate.id)).collect();
        let plates = if asked.is_empty() { all } else { asked };
        if plates.is_empty() {
            return Err(Problem::NotOnAPlate);
        }
        let same = |known: &[&Plate]| known.len() == plates.len() && known.iter().zip(&plates).all(|(first, second)| first.id == second.id);
        let quantity = member.quantity.get() as usize;
        if let Some((_, members)) = groups.iter_mut().find(|(known, _)| same(known)) {
            members.push((object, quantity));
        } else if groups.iter().any(|(known, _)| known.iter().any(|plate| plates.iter().any(|own| own.id == plate.id))) {
            return Err(Problem::MembersOnMixedPlates);
        } else {
            groups.push((plates, vec![(object, quantity)]));
        }
    }
    Ok(groups)
}

pub fn plates_of(document: &Document, unit: &UnitId, plate: &PlateId) -> Vec<PlateId> {
    let Some(own) = document.units.get(unit) else { return Vec::new() };
    let Ok(groups) = groups(document, own, std::slice::from_ref(plate)) else { return vec![plate.clone()] };
    let is_other = |plates: &[&Plate]| plates.iter().all(|own| own.id != *plate);
    let others = groups.iter().filter(|(plates, _)| is_other(plates)).flat_map(|(plates, _)| plates.iter().map(|own| own.id.clone()));
    let mut found = vec![plate.clone()];
    found.extend(others);
    found
}

fn placed_units(plates: &[&Plate], members: &[(&Object, usize)]) -> usize {
    let placed = |object: &Object| plates.iter().flat_map(|plate| &plate.placements).filter(|placement| placement.object == object.id).count();
    members.iter().map(|(object, quantity)| placed(object) / quantity).min().unwrap_or(0)
}

#[expect(clippy::too_many_arguments)]
pub fn fill(document: &Document, machines: &[Machine], outlines: Outlines, unit: &UnitId, on: &[PlateId], full: Full, most: Option<u32>, effort: Effort) -> Result<Filling, Problem> {
    let own = document.units.get(unit).ok_or(Problem::UnknownUnit)?;
    let mut limit = most.map_or(MOST, |most| most as usize);
    let mut rounds: Vec<(usize, Vec<(usize, PlateFilling)>)> = Vec::new();
    let mut groups = groups(document, own, on)?;
    let is_main = |plates: &[&Plate]| on.is_empty() || plates.iter().any(|plate| on.contains(&plate.id));
    if !groups.iter().any(|(plates, _)| is_main(plates)) {
        return Err(Problem::NotOnAPlate);
    }
    groups.sort_by_key(|(plates, _)| !is_main(plates));
    let before = groups.iter().filter(|(plates, _)| is_main(plates)).map(|(plates, members)| placed_units(plates, members)).min().unwrap_or(0);
    for (plates, objects) in groups {
        let kept = if is_main(&plates) { 0 } else { placed_units(&plates, &objects).saturating_sub(before) };
        let (mut round, mut left) = (Vec::new(), limit + kept);
        for plate in plates {
            let reader = Reader { document, plate };
            let members = objects.iter().map(|(object, quantity)| member(&reader, outlines, object, *quantity, full.is_tight)).collect::<Result<Vec<_>, _>>()?;
            let (count, filling) = fill_plate(&reader, machines, outlines, &members, full, left, effort)?;
            left -= count;
            round.push((count, filling));
        }
        limit = limit.min((limit + kept - left).saturating_sub(kept));
        rounds.push((kept, round));
    }
    if limit == 0 {
        return Err(Problem::DoesNotFit);
    }
    let mut plates = Vec::new();
    for (kept, round) in rounds {
        let mut left = limit + kept;
        for (count, mut filling) in round {
            let kept = count.min(left);
            for (object, transforms) in &mut filling.pieces {
                let quantity = own.members.iter().find(|member| member.object == *object).map_or(1, |member| member.quantity.get() as usize);
                transforms.truncate(kept * quantity);
            }
            left -= kept;
            plates.push(filling);
        }
    }
    let on = if on.is_empty() { plates.iter().map(|filling| filling.plate.clone()).collect() } else { on.to_vec() };
    Ok(Filling { unit: unit.clone(), count: u32::try_from(limit).unwrap_or(u32::MAX), plates, on, full })
}

pub fn fullest(document: &Document, machines: &[Machine], outlines: Outlines, unit: &UnitId, on: &[PlateId], most: Option<u32>, effort: Effort) -> Result<Filling, Problem> {
    let chosen = document.units.get(unit).ok_or(Problem::UnknownUnit)?.full.filter(|full| *full != Full::default());
    if let Some(full) = chosen {
        return fill(document, machines, outlines, unit, on, full, most, effort);
    }
    let roomy = fill(document, machines, outlines, unit, on, Full::default(), most, effort);
    if roomy.as_ref().is_ok_and(|filling| Some(filling.count) == most) {
        return roomy;
    }
    let tight = fill(document, machines, outlines, unit, on, Full::SNUG, most, effort);
    let count = |filling: &Result<Filling, Problem>| filling.as_ref().map_or(0, |filling| filling.count);
    if count(&tight) > count(&roomy) { tight } else { roomy }
}

pub fn move_tower(document: &Document, plate: &Plate, at: [f64; 2]) -> Command {
    let value = |key: &str, number: f64| {
        let text = format!("{}", (number * 1000.0).round() / 1000.0);
        let known = effective(&document.profiles, &plate.settings.process, key);
        if matches!(known, Some(SettingValue::Many(_))) { SettingValue::Many(vec![text]) } else { SettingValue::One(text) }
    };
    let set: Settings = [("wipe_tower_x", at[0]), ("wipe_tower_y", at[1])].map(|(key, number)| (key.to_owned(), value(key, number))).into_iter().collect();
    Command::ChangeSettings { plate: plate.id.clone().into(), section: Section::Process, set, reset: Vec::new() }
}

impl Filling {
    pub fn commands(&self, document: &Document, full: Option<Full>) -> Vec<Command> {
        let mut commands = Vec::new();
        for filling in &self.plates {
            let Some(plate) = document.plates.iter().find(|plate| plate.id == filling.plate) else { continue };
            commands.extend(filling.tower.map(|at| move_tower(document, plate, at)));
            for (object, transforms) in &filling.pieces {
                let own: Vec<&Placement> = plate.placements.iter().filter(|placement| placement.object == *object).collect();
                let kept = own.iter().zip(transforms).map(|(placement, transform)| (placement.id.clone().into(), transform.clone())).collect::<Vec<_>>();
                if !kept.is_empty() {
                    commands.push(Command::SetTransforms { transforms: kept });
                }
                if let (Some(copied), Some(added)) = (own.first(), transforms.get(own.len()..).filter(|added| !added.is_empty())) {
                    commands.push(Command::CopyPiece { name: None, piece: copied.id.clone().into(), transforms: added.to_vec() });
                }
                let removed: Vec<PlacementId> = own.iter().skip(transforms.len()).map(|placement| placement.id.clone()).collect();
                if !removed.is_empty() {
                    commands.push(Command::RemovePieces { pieces: removed.into_iter().map(Into::into).collect() });
                }
            }
        }
        commands.push(Command::SetUnitFull { unit: self.unit.clone().into(), full, plates: if full.is_some() { self.on.clone() } else { Vec::new() } });
        commands
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Signature(BTreeMap<(PlateId, ObjectId), Vec<i64>>, Full);

pub fn signature(document: &Document, machines: &[Machine], outlines: Outlines, unit: &UnitId) -> Option<Signature> {
    let own = document.units.get(unit)?;
    let full = own.full?;
    let mut found = BTreeMap::new();
    for member in &own.members {
        let object = document.objects.get(&member.object)?;
        for plate in &document.plates {
            if !own.fills(&plate.id) {
                continue;
            }
            let Some(copy) = plate.placements.iter().find(|placement| placement.object == object.id) else { continue };
            let reader = Reader { document, plate };
            let shape = linear(&copy.transform);
            let mut values: Vec<f64> = (0..3).map(|row| shape[row * 3 + 2]).collect();
            for first in 0..3 {
                values.extend((first..3).map(|second| shape[first * 3] * shape[second * 3] + shape[first * 3 + 1] * shape[second * 3 + 1]));
            }
            let overhangs = outlines.object(object, &shape).is_some_and(|seen| seen.needs_support());
            values.extend(reader.growth(object, overhangs));
            values.extend(reader.bed(machines).unwrap_or_default());
            values.extend(reader.excluded().map(|outline| outline.area()));
            values.extend(reader.tower().map(|tower| tower.size()[0] * 1000.0 + tower.size()[1] + tower.brim / 100.0));
            values.extend(object.parts.iter().flat_map(|part| part.transform.0));
            values.push(object.parts.iter().map(|part| part.mesh.vertices.len() as f64).sum());
            values.push(f64::from(member.quantity.get()));
            found.insert((plate.id.clone(), object.id.clone()), values.into_iter().map(|value| (value * 1e4).round() as i64).collect());
        }
    }
    Some(Signature(found, full))
}

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Spacing {
    pub nearest: f64,
    pub growth: f64,
    pub edge: f64,
}

pub fn spacing(document: &Document, machines: &[Machine], outlines: Outlines, plate: &Plate) -> Option<Spacing> {
    let reader = Reader { document, plate };
    let bed = reader.bed(machines)?;
    let mut placed = Vec::new();
    let mut growth = 0.0_f64;
    for placement in &plate.placements {
        let object = document.objects.get(&placement.object)?;
        let seen = outlines.object(object, &linear(&placement.transform))?;
        growth = growth.max(reader.growth(object, seen.needs_support()).into_iter().fold(0.0, f64::max));
        placed.push(seen.outline.moved([placement.transform.0[9], placement.transform.0[10]]));
    }
    let mut nearest = f64::INFINITY;
    let mut edge = f64::INFINITY;
    for (index, first) in placed.iter().enumerate() {
        edge = edge.min(-first.left()).min(-first.front()).min(bed[0] - first.right()).min(bed[1] - first.back());
        for second in &placed[index + 1..] {
            let half = CIRCLE.len() / 2;
            let apart = (0..CIRCLE.len()).map(|side| -first.reach[side] - second.reach[(side + half) % CIRCLE.len()]);
            nearest = nearest.min(apart.fold(f64::NEG_INFINITY, f64::max));
        }
    }
    Some(Spacing { nearest, growth, edge })
}

pub type Room = (Vec<Command>, Vec<MemberPositions>);

#[derive(Clone, Debug, PartialEq)]
pub struct NoRoom {
    pub plate: PlateId,
    pub object: ObjectId,
    pub wanted: usize,
    pub free: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RoomProblem {
    Layout(Problem),
    NoRoom(NoRoom),
}

impl From<Problem> for RoomProblem {
    fn from(problem: Problem) -> Self {
        Self::Layout(problem)
    }
}

pub fn make_room(document: &Document, machines: &[Machine], missing: &[MissingPlacements], on: Option<&PlateId>, extra_gap: f64) -> Result<Room, RoomProblem> {
    let mut wanted: BTreeMap<PlateId, Vec<&MissingPlacements>> = BTreeMap::new();
    for need in missing {
        let holds = |plate: &&Plate| plate.placements.iter().any(|placement| placement.object == need.object);
        let plate = on.or(need.plate.as_ref()).cloned().or_else(|| document.plates.iter().find(holds).map(|plate| plate.id.clone()));
        wanted.entry(plate.ok_or(Problem::NotOnAPlate)?).or_default().push(need);
    }
    let mut room: Room = (Vec::new(), Vec::new());
    for (plate, needs) in &wanted {
        let own = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
        let reader = Reader { document, plate: own };
        let extra = (extra_gap.clamp(0.0, 100.0) * 10.0) as u32;
        let tries = levels(extra);
        let mut problem = None;
        let mut found = None;
        let comfortable = has_supports(&reader, needs).then_some(Full { extra_gap_tenths: extra.saturating_add(COMFORTABLE), is_tight: false });
        for full in comfortable.into_iter().chain(tries) {
            match beside(&reader, machines, needs, full) {
                Ok(positions) => found = Some((Vec::new(), positions)),
                Err(refused) => problem = Some(refused),
            }
            if found.is_some() {
                break;
            }
        }
        for full in tries {
            if found.is_none() {
                found = together(&reader, machines, needs, full)?;
            }
        }
        let (commands, positions) = found.ok_or_else(|| problem.unwrap_or(RoomProblem::Layout(Problem::DoesNotFit)))?;
        room.0.extend(commands);
        room.1.extend(positions);
    }
    Ok(room)
}

fn has_supports(reader: &Reader, needs: &[&MissingPlacements]) -> bool {
    let objects = needs.iter().filter_map(|need| reader.document.objects.get(&need.object));
    objects.filter_map(|object| member(reader, Outlines, object, 1, false).ok()).any(|member| member.supports.is_there)
}

fn beside(reader: &Reader, machines: &[Machine], needs: &[&MissingPlacements], full: Full) -> Result<Vec<MemberPositions>, RoomProblem> {
    let outlines = Outlines;
    let bed = reader.bed(machines).ok_or_else(|| Problem::UnknownBed(reader.plate.id.clone()))?;
    let mut obstacles = fixed(reader, outlines, full.is_tight, |_| false);
    let mut positions = Vec::new();
    for need in needs {
        let object = reader.document.objects.get(&need.object).ok_or(Problem::UnknownUnit)?;
        let member = member(reader, outlines, object, 1, full.is_tight)?;
        let (gap, edge) = distances(full, member.supports);
        let tower = reader.tower().map(|tower| Obstacle { outline: tower.outline(tower.at).grown(tower_margin(full, member.supports)) });
        let around = obstacles.iter().cloned().chain(tower).collect();
        let ground = Ground { low: [edge; 2], high: bed.map(|side| side - edge), obstacles: around, gap };
        let wanted = need.placements as usize;
        let (free, places) = pack(&ground, &[Kind { outline: member.outline, quantity: 1 }], wanted, Effort::Quick);
        if free < wanted {
            return Err(RoomProblem::NoRoom(NoRoom { plate: reader.plate.id.clone(), object: need.object.clone(), wanted, free }));
        }
        let places = places.into_iter().flatten().collect::<Vec<_>>();
        obstacles.extend(places.iter().map(|place| Obstacle { outline: member.outline.turned(place.steps).moved(place.at) }));
        let transforms = places.into_iter().map(|place| member.transform(place, [0.0; 2])).collect();
        positions.push(MemberPositions { object: need.object.clone().into(), plate: Some(reader.plate.id.clone().into()), transforms });
    }
    Ok(positions)
}

pub(crate) fn together(reader: &Reader, machines: &[Machine], needs: &[&MissingPlacements], full: Full) -> Result<Option<Room>, RoomProblem> {
    let outlines = Outlines;
    let mut amounts: BTreeMap<&ObjectId, usize> = BTreeMap::new();
    for placement in &reader.plate.placements {
        *amounts.entry(&placement.object).or_default() += 1;
    }
    for need in needs {
        *amounts.entry(&need.object).or_default() += need.placements as usize;
    }
    let mut members = Vec::new();
    for (object, quantity) in &amounts {
        let object = reader.document.objects.get(*object).ok_or(Problem::UnknownUnit)?;
        members.push(member(reader, outlines, object, *quantity, full.is_tight)?);
    }
    let (count, filling) = arrange(reader, machines, outlines, &members, full, 1, Effort::Best)?;
    if count == 0 {
        return Ok(None);
    }
    let mut commands = filling.tower.map(|at| move_tower(reader.document, reader.plate, at)).into_iter().collect::<Vec<_>>();
    let (mut transforms, mut positions) = (Vec::new(), Vec::new());
    for (object, places) in filling.pieces {
        let own: Vec<&Placement> = reader.plate.placements.iter().filter(|placement| placement.object == object).collect();
        transforms.extend(own.iter().zip(&places).map(|(placement, transform)| (placement.id.clone().into(), transform.clone())));
        let added = places[own.len().min(places.len())..].to_vec();
        if !added.is_empty() {
            positions.push(MemberPositions { object: object.into(), plate: Some(reader.plate.id.clone().into()), transforms: added });
        }
    }
    commands.push(Command::SetTransforms { transforms });
    Ok(Some((commands, positions)))
}

fn on_free_ground(reader: &Reader, machines: &[Machine], object: &ObjectId, most: usize) -> Result<usize, RoomProblem> {
    let mut best = 0;
    for full in levels(0) {
        let need = MissingPlacements { object: object.clone(), plate: None, placements: u32::try_from(most).unwrap_or(u32::MAX) };
        match beside(reader, machines, &[&need], full) {
            Ok(_) => return Ok(most),
            Err(RoomProblem::NoRoom(room)) => best = best.max(room.free),
            Err(problem) => return Err(problem),
        }
    }
    Ok(best)
}

pub fn loose_that_fit(document: &Document, machines: &[Machine], unit: &UnitId, plate: &PlateId) -> Result<Vec<(ObjectId, u32)>, RoomProblem> {
    let own = document.units.get(unit).ok_or(Problem::UnknownUnit)?;
    let on = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
    if own.members.len() < 2 {
        return Ok(Vec::new());
    }
    let needs = |member: &slicer_model::UnitMember| MissingPlacements { object: member.object.clone(), plate: Some(plate.clone()), placements: member.quantity.get() };
    let whole: Vec<MissingPlacements> = own.members.iter().map(needs).collect();
    match make_room(document, machines, &whole, Some(plate), 0.0) {
        Ok(_) => return Ok(Vec::new()),
        Err(RoomProblem::NoRoom(_) | RoomProblem::Layout(Problem::DoesNotFit)) => {}
        Err(problem) => return Err(problem),
    }
    let reader = Reader { document, plate: on };
    let mut found = Vec::new();
    for member in &own.members {
        let free = on_free_ground(&reader, machines, &member.object, MOST)?;
        if free > 0 {
            found.push((member.object.clone(), u32::try_from(free).unwrap_or(u32::MAX)));
        }
    }
    Ok(found)
}

pub fn place_loose(document: &Document, machines: &[Machine], plate: &PlateId, wanted: &[(ObjectId, u32)]) -> Result<Vec<MemberPositions>, RoomProblem> {
    let on = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
    let reader = Reader { document, plate: on };
    let needs: Vec<MissingPlacements> =
        wanted.iter().map(|(object, count)| MissingPlacements { object: object.clone(), plate: None, placements: *count }).collect();
    let needs: Vec<&MissingPlacements> = needs.iter().collect();
    let [roomy, snug] = levels(0);
    beside(&reader, machines, &needs, roomy).or_else(|_| beside(&reader, machines, &needs, snug))
}

pub fn arrange_plate(document: &Document, machines: &[Machine], plate: &PlateId, extra_gap: f64) -> Result<Vec<Command>, RoomProblem> {
    let own = document.plates.iter().find(|own| own.id == *plate).ok_or(Problem::NotOnAPlate)?;
    let extra = (extra_gap.clamp(0.0, 100.0) * 10.0) as u32;
    for full in levels(extra) {
        if let Some((commands, _)) = together(&Reader { document, plate: own }, machines, &[], full)? {
            return Ok(commands);
        }
    }
    Err(Problem::DoesNotFit.into())
}
