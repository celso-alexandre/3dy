use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::Arc;

use slicer_mcp::{Prepared, prepare_mesh};
use slicer_model::{ColorId, Mesh, PartPaint, SlotIndex};
use slicer_paint::{Along, Cleaned, Cleanup, Eye, Found, Layer, Outline, Pair, Parts, Pull, Rims, Shades, Spot, Stop, Stroke, Surface, along, canvas, clean, clean_with, details, finish, finished, main_shade, open_to, painted, repair, sits_on, spread};

const REPAIR_STRENGTH: f32 = 1.2;

pub struct Kit {
    prepared: Arc<Prepared>,
    start: Vec<Shades>,
    details: Vec<u8>,
    colored: Option<Parts>,
    scale: f32,
    pub up: [f32; 3],
}

#[derive(Clone)]
pub struct Look {
    pub paint: Arc<PartPaint>,
    pub raw: Arc<Vec<Shades>>,
    pub base: u8,
    pub same: Same,
    pub packed: Arc<Vec<u32>>,
    meant: Arc<Vec<u8>>,
    left: Arc<Vec<(u32, Shades)>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Same(pub [u8; 256]);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sticker {
    Eyes,
    Mouth,
    Cheeks,
}

#[derive(Clone)]
pub struct Placed {
    pub kind: Sticker,
    pub before: Look,
    pub gesture: u64,
    pub first: Spot,
    pub pair: Option<Pair>,
    pub second: Option<Spot>,
    pub size: f32,
}

#[derive(Clone)]
pub enum Move {
    New { face: u32, center: [f32; 3] },
    Both { face: u32, center: [f32; 3] },
    Partner { face: u32, center: [f32; 3] },
    Again,
    Size(f32),
}

#[derive(Clone)]
pub enum Work {
    Fill { stop: Arc<Stop>, clicked: u32, color: u8 },
    Stroke(Stroke),
    Repair(Stroke),
    Changes(Arc<Vec<(u32, Shades)>>),
    Erase { leftovers: Vec<Found>, placed: Placed },
    Stick { placed: Placed, change: Move, colors: [u8; 2] },
}

pub struct Outcome {
    pub look: Look,
    pub placed: Option<Placed>,
    pub leftovers: Vec<Found>,
    pub has_partner: bool,
}

#[derive(Clone)]
pub struct Taken {
    pub patches: usize,
    pub changes: Arc<Vec<(u32, Shades)>>,
}

pub struct Review {
    pub patches: Vec<(Found, Arc<Vec<(u32, Shades)>>)>,
    pub of: Arc<PartPaint>,
    pub changes: Arc<Vec<(u32, Shades)>>,
    pub specks: Vec<Found>,
    pub wider: Arc<Vec<(u32, Shades)>>,
    pub thin: Vec<Found>,
    pub too_thin: usize,
}

impl Same {
    pub fn new(base: u8, slots: &BTreeMap<ColorId, SlotIndex>) -> Self {
        let mut same: [u8; 256] = std::array::from_fn(|color| color as u8);
        for (color, slot) in slots {
            let first = slots.iter().find(|(first, other)| first.0 != 0 && *other == slot);
            same[usize::from(color.0)] = first.map_or(color.0, |(first, _)| first.0);
        }
        same[0] = same[usize::from(base)];
        Self(same)
    }

    pub fn of(&self, shades: Shades) -> Shades {
        shades.map(|shade| self.0[usize::from(shade)])
    }
}

impl Work {
    pub fn paint_with(&mut self, [main, second]: [u8; 2]) {
        match self {
            Self::Fill { color, .. } => *color = main,
            Self::Stroke(stroke) => stroke.color = main,
            Self::Stick { colors, .. } => *colors = [main, second],
            Self::Repair(_) | Self::Changes(_) | Self::Erase { .. } => {}
        }
    }
}

impl Kit {
    pub fn new(mesh: &Arc<Mesh>, paint: &PartPaint, same: &Same) -> Self {
        let prepared = prepare_mesh(mesh);
        let shades = filled(&canvas::read(&prepared.surface, &paint.color), same);
        let colors: Vec<u8> = shades.iter().map(main_shade).collect();
        let is_painted = colors.iter().any(|color| *color != colors[0]);
        let colored = is_painted.then(|| Parts::new(&prepared.surface, Some(&colors)));
        if colored.is_none() {
            prepared.parts();
        }
        Self { prepared, start: shades, details: Vec::new(), colored, scale: 1.0, up: [0.0, 0.0, 1.0] }
    }

    pub fn with_details(mut self, scale: f32) -> Self {
        self.scale = scale;
        if self.colored.is_some() {
            self.details = details(self.surface(), &self.start, self.parts(), scale);
        }
        self.start = Vec::new();
        self
    }

    pub fn standing(self, up: [f32; 3]) -> Self {
        Self { up, ..self }
    }

    pub fn surface(&self) -> &Surface {
        &self.prepared.surface
    }

    pub fn mesh(&self) -> &Mesh {
        &self.prepared.mesh
    }

    pub fn parts(&self) -> &Parts {
        self.colored.as_ref().unwrap_or_else(|| self.prepared.parts())
    }

    pub fn face(&self, triangle: usize, point: [f32; 3]) -> Option<u32> {
        self.prepared.face(triangle, point)
    }

    pub fn island(&self, shades: &[Shades], face: u32) -> Vec<u32> {
        const MOST: usize = 400_000;
        let color = main_shade(&shades[face as usize]);
        let mut seen = HashSet::from([face]);
        let mut found = vec![face];
        let mut at = 0;
        while at < found.len() && found.len() < MOST {
            for link in self.surface().links(found[at] as usize) {
                if main_shade(&shades[link.other as usize]) == color && seen.insert(link.other) {
                    found.push(link.other);
                }
            }
            at += 1;
        }
        found
    }
}

pub fn filled(raw: &[Shades], same: &Same) -> Vec<Shades> {
    raw.iter().map(|shades| same.of(*shades)).collect()
}

impl Look {
    pub fn read(kit: &Kit, paint: Arc<PartPaint>, base: u8, same: Same) -> Self {
        let raw = canvas::read(kit.surface(), &paint.color);
        let meant = finished(kit.surface(), &paint.finished);
        Self::of(raw, paint, base, same, meant)
    }

    fn of(raw: Vec<Shades>, paint: Arc<PartPaint>, base: u8, same: Same, meant: Vec<u8>) -> Self {
        let packed = raw.iter().map(|shades| u32::from_le_bytes(same.of(*shades))).collect();
        Self { paint, raw: Arc::new(raw), base, same, packed: Arc::new(packed), meant: Arc::new(meant), left: Arc::default() }
    }

    fn meaning(mut self, kit: &Kit, before: &Self, faces: impl Iterator<Item = (u32, u8)>) -> Self {
        let mut meant = Vec::clone(&before.meant);
        faces.for_each(|(face, quarters)| meant[face as usize] |= quarters);
        if meant != *before.meant {
            let finished = finish(kit.surface(), &meant, &before.paint.finished);
            self.paint = Arc::new(PartPaint { finished, ..PartPaint::clone(&self.paint) });
        }
        self.meant = Arc::new(meant);
        self
    }

    pub fn is_alike(&self, kit: &Kit, first: u32, second: u32) -> bool {
        let state = |face: u32| {
            let face = face as usize;
            Some((*self.packed.get(face)?, *self.meant.get(face)? != 0, kit.details.get(face).is_some_and(|detail| *detail != 0)))
        };
        first == second || state(first).is_some() && state(first) == state(second)
    }

    pub fn open_to(&self, kit: &Kit, clicked: u32) -> Vec<u8> {
        open_to(kit.surface(), &self.shades(), &self.meant, &kit.details, clicked)
    }

    pub fn shades(&self) -> Vec<Shades> {
        filled(&self.raw, &self.same)
    }

    fn changed(&self, kit: &Kit, changes: &[(u32, Shades)]) -> Self {
        let mut raw = Vec::clone(&self.raw);
        for (face, new) in changes {
            for (old, new) in raw[*face as usize].iter_mut().zip(new) {
                if self.same.0[usize::from(*old)] != *new {
                    *old = *new;
                }
            }
        }
        let color = canvas::write(kit.surface(), &raw, &self.raw, &self.paint.color);
        Self::of(raw, Arc::new(PartPaint { color, ..PartPaint::clone(&self.paint) }), self.base, self.same, Vec::clone(&self.meant))
    }

    fn painted(&self, kit: &Kit, color: slicer_model::Paint) -> Self {
        Self::read(kit, Arc::new(PartPaint { color, ..PartPaint::clone(&self.paint) }), self.base, self.same)
    }

    pub fn colors(&self) -> BTreeSet<ColorId> {
        let mut seen = [false; 256];
        self.raw.iter().flatten().for_each(|shade| seen[usize::from(if *shade == 0 { self.base } else { *shade })] = true);
        (0..=255_u8).filter(|shade| seen[usize::from(*shade)]).map(ColorId).collect()
    }
}

fn layers(kind: Sticker, size: f32, [color, light]: [u8; 2]) -> Vec<Layer> {
    let layer = |outline: Outline| vec![Layer { outline, offset: [0.0; 2], turn: 0.0, color, is_mirrored: true }];
    let highlight = (light != color).then_some(light);
    match kind {
        Sticker::Eyes => Eye { width: size * 0.86, height: size, white: None, iris: None, pupil: color, highlight }.layers(),
        Sticker::Mouth => layer(Outline::Arc { width: size, bow: size * 0.3, thickness: size * 0.12 }),
        Sticker::Cheeks => layer(Outline::Ellipse { width: size, height: size * 0.72 }),
    }
}

fn spot(kit: &Kit, face: u32, center: [f32; 3], size: f32) -> Spot {
    Spot::new(kit.surface(), face, center, size, kit.up)
}

fn moved(kit: &Kit, mut placed: Placed, change: Move, shades: &[Shades]) -> Placed {
    let surface = kit.surface();
    match change {
        Move::New { face, center } => {
            placed.first = spot(kit, face, center, placed.size);
            let known = (placed.kind == Sticker::Eyes).then_some(shades);
            let is_paired = placed.kind != Sticker::Mouth;
            placed.pair = is_paired.then(|| Pair::find(surface, known, face, center, placed.size, kit.up)).flatten();
        }
        Move::Both { face, center } => {
            placed.pair = placed.pair.map(|pair| pair.with_first(surface, face, center).unwrap_or(pair));
            placed.first = spot(kit, face, center, placed.size);
        }
        Move::Partner { face, center } => match placed.pair {
            Some(pair) => placed.pair = Some(pair.with_second(surface, face, center)),
            None => placed.second = Some(spot(kit, face, center, placed.size)),
        },
        Move::Size(size) => {
            placed.size = size;
            placed.first = spot(kit, placed.first.face, placed.first.center, size);
            placed.second = placed.second.map(|second| spot(kit, second.face, second.center, size));
            placed.pair = placed.pair.map(|pair| {
                let pair = Pair { size, ..pair };
                let first = spot(kit, pair.first.face, pair.first.center, size).facing(&pair.symmetry);
                Pair { first, ..pair.with_second(surface, pair.second.face, pair.second.center) }
            });
        }
        Move::Again => {}
    }
    if let Some(pair) = &placed.pair {
        (placed.first, placed.second) = (pair.first, Some(pair.second));
    }
    placed
}

fn stick(kit: &Kit, placed: Placed, change: Move, colors: [u8; 2]) -> Outcome {
    let (surface, before) = (kit.surface(), placed.before.clone());
    let mut shades = before.shades();
    let placed = moved(kit, placed, change, &shades);
    let layers = layers(placed.kind, placed.size, colors);
    let both = [Some(placed.first), placed.second];
    let stamp = |paint: slicer_model::Paint| {
        let spots = both.iter().enumerate().filter_map(|(at, spot)| Some((at == 1, spot.as_ref()?)));
        spots.fold(paint, |paint, (is_partner, spot)| spot.place(surface, kit.mesh(), &paint, &layers, is_partner))
    };
    let (paint, leftovers) = match &placed.pair {
        Some(pair) if placed.kind == Sticker::Eyes => {
            let replaced = pair.replace(surface, kit.mesh(), &before.paint.color, &shades, &layers);
            (replaced.paint, replaced.leftovers)
        }
        None if placed.kind == Sticker::Eyes => {
            let old = shades.clone();
            for spot in both.iter().flatten() {
                let Some(skin) = spot.skin(surface, &shades, placed.size) else { continue };
                let erased = spot.erase(surface, &shades, placed.size, skin);
                erased.into_iter().for_each(|(face, new)| shades[face as usize] = new);
            }
            (stamp(canvas::write(surface, &shades, &old, &before.paint.color)), Vec::new())
        }
        _ => (stamp(before.paint.color.clone()), Vec::new()),
    };
    let has_partner = placed.kind == Sticker::Mouth || placed.second.is_some();
    Outcome { look: before.painted(kit, paint), placed: Some(placed), leftovers, has_partner }
}

fn erased(kit: &Kit, shades: &[Shades], leftovers: &[Found], placed: &Placed) -> Vec<(u32, Shades)> {
    let away = |spot: &Spot, point: [f32; 3]| (0..3).map(|axis| (spot.center[axis] - point[axis]).powi(2)).sum::<f32>().sqrt();
    let spots: Vec<Spot> = [Some(placed.first), placed.second].into_iter().flatten().collect();
    let mut changes = Vec::new();
    for found in leftovers {
        let Some(near) = spots.iter().min_by(|a, b| away(a, found.center).total_cmp(&away(b, found.center))) else { continue };
        let skin = near.skin(kit.surface(), shades, placed.size).unwrap_or(placed.before.same.0[0]);
        let own = |face: &u32| spots.iter().all(|spot| away(spot, kit.surface().centers[*face as usize]) > placed.size * 0.56);
        changes.extend(kit.island(shades, found.face).into_iter().filter(own).map(|face| (face, [skin; 4])));
    }
    changes
}

fn different(new: &Shades, old: &Shades) -> u8 {
    (0..4).filter(|quarter| new[*quarter] != old[*quarter]).fold(0, |mask, quarter| mask | 1 << quarter)
}

fn finished_beside(kit: &Kit, look: &Look, changes: &[(u32, Shades)]) -> Vec<(u32, u8)> {
    let new: HashMap<u32, u8> = changes.iter().map(|(face, new)| (*face, main_shade(new))).collect();
    let is_finished = |face: u32, color: u8| look.meant[face as usize] != 0 && !new.contains_key(&face) && main_shade(&look.packed[face as usize].to_le_bytes()) == color;
    let touches = |(face, color): &(&u32, &u8)| kit.surface().links(**face as usize).iter().any(|link| is_finished(link.other, **color));
    let mut found: Vec<u32> = new.iter().filter(touches).map(|(face, _)| *face).collect();
    let mut seen: HashSet<u32> = found.iter().copied().collect();
    let mut at = 0;
    while at < found.len() {
        for link in kit.surface().links(found[at] as usize) {
            if new.get(&link.other).is_some_and(|color| *color == new[&found[at]]) && seen.insert(link.other) {
                found.push(link.other);
            }
        }
        at += 1;
    }
    found.into_iter().map(|face| (face, 15)).collect()
}

fn with_rims(kit: &Kit, look: &Look, changes: &mut Vec<(u32, Shades)>, meant: &mut Vec<(u32, u8)>, open: &[u8], rims: &Rims) -> Along {
    let shades = look.shades();
    let found = along(kit.surface(), &shades, changes, |face| open[face as usize], rims);
    let places: HashMap<u32, usize> = changes.iter().enumerate().map(|(at, (face, _))| (*face, at)).collect();
    for (face, new) in &found.changes {
        match places.get(face) {
            Some(at) => changes[*at].1 = *new,
            None => changes.push((*face, *new)),
        }
        meant.push((*face, different(new, &shades[*face as usize])));
    }
    found
}

pub fn perform(kit: &Kit, look: &Look, work: Work) -> Outcome {
    let mut meant: Vec<(u32, u8)> = Vec::new();
    let mut left: Vec<(u32, Shades)> = Vec::new();
    let changes: Vec<(u32, Shades)> = match work {
        Work::Fill { stop, clicked, color } => {
            let open = look.open_to(kit, clicked);
            meant.extend(kit.parts().reached(&stop).map(|face| (*face, open[*face as usize])).filter(|(_, open)| *open != 0));
            let shades = look.shades();
            let mut changes = meant.iter().map(|(face, open)| (*face, painted(&shades[*face as usize], color, *open))).collect();
            left = with_rims(kit, look, &mut changes, &mut meant, &open, &Rims::of_area(kit.scale)).undecided;
            changes
        }
        Work::Stroke(stroke) => {
            let clicked = stroke.points.first().map_or(0, |(face, _)| *face);
            let (open, shades) = (look.open_to(kit, clicked), look.shades());
            let mut changes = spread(kit.surface(), &shades, &stroke, &Pull::default());
            for (face, new) in &mut changes {
                let (before, open) = (&shades[*face as usize], open[*face as usize]);
                *new = std::array::from_fn(|quarter| if open & 1 << quarter != 0 { new[quarter] } else { before[quarter] });
                meant.push((*face, different(new, before)));
            }
            changes.retain(|(face, new)| *new != shades[*face as usize]);
            with_rims(kit, look, &mut changes, &mut meant, &open, &Rims::of_stroke(kit.scale));
            changes
        }
        Work::Repair(stroke) => repair(kit.surface(), &look.shades(), &stroke, REPAIR_STRENGTH),
        Work::Changes(changes) => changes.to_vec(),
        Work::Erase { leftovers, placed } => erased(kit, &look.shades(), &leftovers, &placed),
        Work::Stick { placed, change, colors } => {
            let outcome = stick(kit, placed, change, colors);
            let plain = outcome.placed.clone().map(|placed| stick(kit, placed, Move::Again, [colors[0]; 2]).look);
            let before = look.shades();
            let touched = |look: &Look| look.shades().iter().zip(&before).map(|(new, old)| different(new, old)).collect::<Vec<_>>();
            let (shown, plain) = (touched(&outcome.look), plain.map(|plain| touched(&plain)));
            let whole = shown.into_iter().enumerate().map(|(face, quarters)| (face as u32, quarters | plain.as_ref().map_or(0, |plain| plain[face])));
            let sealed = outcome.look.clone().meaning(kit, look, whole);
            return Outcome { look: sealed, ..outcome };
        }
    };
    let is_changed = changes.iter().any(|(face, new)| look.same.of(look.raw[*face as usize]) != *new);
    let new = if is_changed { look.changed(kit, &changes) } else { look.clone() };
    if meant.is_empty() {
        meant = finished_beside(kit, look, &changes);
    }
    let mut new = new.meaning(kit, look, meant.into_iter());
    left.extend(look.left.iter());
    new.left = Arc::new(left);
    Outcome { look: new, placed: None, leftovers: Vec::new(), has_partner: true }
}

pub fn inside(kit: &Kit, look: &Look, clicked: u32) -> Option<Taken> {
    let shades = look.shades();
    let found = slicer_paint::inside(kit.prepared.parts(), kit.surface(), &shades, |face| look.meant[face as usize] == 0, clicked, kit.scale)?;
    let mut changes: HashMap<u32, Shades> = HashMap::new();
    for patch in &found.patches {
        let colors: BTreeSet<u8> = patch.iter().map(|face| main_shade(&shades[*face as usize])).collect();
        for face in patch.iter().flat_map(|face| kit.surface().links(*face as usize)).map(|link| link.other) {
            let old = shades[face as usize];
            let new = old.map(|shade| if colors.contains(&shade) { found.color } else { shade });
            if main_shade(&old) == found.color && look.meant[face as usize] == 0 && new != old {
                changes.insert(face, new);
            }
        }
        changes.extend(patch.iter().map(|face| (*face, [found.color; 4])));
    }
    Some(Taken { patches: found.patches.len(), changes: Arc::new(changes.into_iter().collect()) })
}

fn difference(shades: &[Shades], cleaned: &Cleaned) -> Vec<(u32, Shades)> {
    let pairs = shades.iter().zip(&cleaned.shades).enumerate();
    pairs.filter(|(_, (old, new))| old != new).map(|(face, (_, new))| (face as u32, *new)).collect()
}

fn leftovers(kit: &Kit, look: &Look, shades: &[Shades], cleaned: &mut [Shades]) -> Vec<Found> {
    let mut places: HashMap<u32, Shades> = HashMap::new();
    places.extend(look.left.iter().rev().copied());
    let is_left = |face: u32| {
        let (old, new) = (shades[face as usize], places.get(&face)?);
        (old != *new && look.meant[face as usize] == 0 && cleaned_alike(&old, new)).then_some(*new)
    };
    let mut seen: HashSet<u32> = HashSet::new();
    let mut starts: Vec<u32> = places.keys().copied().collect();
    starts.sort_unstable();
    let mut found = Vec::new();
    for start in starts {
        if is_left(start).is_none() || !seen.insert(start) {
            continue;
        }
        let (mut faces, mut at) = (vec![start], 0);
        while at < faces.len() {
            for link in kit.surface().links(faces[at] as usize) {
                if is_left(link.other).is_some() && seen.insert(link.other) {
                    faces.push(link.other);
                }
            }
            at += 1;
        }
        let areas = &kit.surface().areas;
        let area = faces.iter().map(|face| areas[*face as usize]).sum();
        let largest = faces.iter().copied().max_by(|a, b| areas[*a as usize].total_cmp(&areas[*b as usize])).unwrap_or(start);
        found.push(Found { face: largest, center: kit.surface().centers[largest as usize], area, width: 0.0, color: main_shade(&shades[largest as usize]) });
        for face in faces {
            if let Some(new) = is_left(face) {
                cleaned[face as usize] = new;
            }
        }
    }
    found
}

fn cleaned_alike(old: &Shades, new: &Shades) -> bool {
    let changed: Vec<u8> = (0..4).filter(|at| old[*at] != new[*at]).map(|at| old[at]).collect();
    changed.windows(2).all(|pair| pair[0] == pair[1]) && main_shade(old) == changed.first().copied().unwrap_or(0)
}

pub fn review(kit: &Kit, look: &Look, scale: f32) -> Review {
    let shades = look.shades();
    let usual = Cleanup::default();
    let settings = Cleanup { speck: usual.speck / (scale * scale), smooth: 0.0, thinnest: usual.thinnest / scale, least_thin: usual.least_thin / (scale * scale), widen: false };
    let colors: Vec<u8> = shades.iter().map(main_shade).collect();
    let is_painted = colors.iter().any(|color| *color != colors[0]);
    let fresh = is_painted.then(|| Parts::new(kit.surface(), Some(&colors)));
    let parts = fresh.as_ref().unwrap_or_else(|| kit.parts());
    let mut cleaned = clean_with(kit.surface(), &shades, &settings, Some(parts));
    cleaned.specks.extend(leftovers(kit, look, &shades, &mut cleaned.shades));
    let changes = Arc::new(difference(&shades, &cleaned));
    let kind: Vec<u8> = shades.iter().map(main_shade).collect();
    let is_stain = |patch: &&slicer_paint::Patch| sits_on(kit.prepared.parts(), kit.surface(), &kind, &patch.faces, patch.holder);
    let patches = cleaned.patches.iter().filter(is_stain).map(|patch| (patch.found, Arc::new(patch.faces.iter().map(|face| (*face, [patch.holder; 4])).collect()))).collect();
    let mut wider = Vec::new();
    let mut thin = cleaned.thin;
    let mut too_thin = 0;
    if !thin.is_empty() {
        let only_wider = Cleanup { speck: 0.0, widen: true, ..settings };
        let widened = clean(kit.surface(), &shades, &only_wider);
        let left = clean_with(kit.surface(), &widened.shades, &settings, Some(parts));
        wider = difference(&shades, &left);
        let away = |a: &Found, b: &Found| (0..3).map(|axis| (a.center[axis] - b.center[axis]).powi(2)).sum::<f32>().sqrt();
        let stays = |found: &Found| left.thin.iter().any(|other| other.color == found.color && away(found, other) < 1.5 / scale);
        too_thin = thin.iter().filter(|found| stays(found)).count();
        thin.retain(|found| !stays(found));
        if thin.is_empty() {
            wider.clear();
        }
    }
    let cleanable: std::collections::HashSet<u32> = changes.iter().map(|(face, _)| *face).collect();
    let specks = cleaned.specks.into_iter().filter(|found| cleanable.contains(&found.face)).collect();
    Review { patches, of: Arc::clone(&look.paint), changes, specks, wider: Arc::new(wider), thin, too_thin }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ball() -> Arc<Mesh> {
        const ROWS: u32 = 60;
        let mut mesh = Mesh::default();
        for index in 0..(ROWS + 1) * ROWS {
            let (side, tall) = ((index % ROWS) as f32 / ROWS as f32 * std::f32::consts::TAU, (index / ROWS) as f32 / ROWS as f32 * std::f32::consts::PI);
            mesh.vertices.push([20.0 * tall.sin() * side.cos(), 20.0 * tall.sin() * side.sin(), 20.0 * tall.cos()]);
        }
        for index in 0..ROWS * ROWS {
            let next = index / ROWS * ROWS + (index + 1) % ROWS;
            mesh.triangles.extend([[index, index + ROWS, next], [next, index + ROWS, next + ROWS]]);
        }
        Arc::new(mesh)
    }

    fn plain() -> Same {
        Same::new(1, &BTreeMap::new())
    }

    fn started() -> (Kit, Look) {
        let kit = Kit::new(&ball(), &PartPaint::default(), &plain());
        let look = Look::read(&kit, Arc::new(PartPaint::default()), 1, plain());
        (kit, look)
    }

    fn stop_at(kit: &Kit, face: usize, which: &str) -> Arc<Stop> {
        let stops = kit.parts().stops(face);
        let node = if which == "last" { stops.last() } else { stops.first() };
        let node = *node.expect("a part");
        Arc::new(Stop { nodes: vec![node], area: kit.parts().areas[node as usize] })
    }

    #[test]
    fn every_triangle_leads_to_its_nearest_face() {
        let (kit, _) = started();
        for face in (0..kit.surface().owners.len()).step_by(37).filter(|face| kit.surface().areas[*face] > 1e-3) {
            let owner = kit.surface().owners[face] as usize;
            assert_eq!(kit.face(owner, kit.surface().centers[face]), Some(face as u32));
        }
        assert_eq!(kit.face(usize::MAX - 1, [0.0; 3]), None);
    }

    #[test]
    fn a_filled_part_is_written_and_read_back() {
        let (kit, look) = started();
        let stop = stop_at(&kit, 500, "last");
        let outcome = perform(&kit, &look, Work::Fill { stop: Arc::clone(&stop), clicked: 500, color: 3 });
        assert_eq!(outcome.look.colors().into_iter().collect::<Vec<_>>(), [ColorId(3)]);
        let again = Look::read(&kit, Arc::clone(&outcome.look.paint), 1, plain());
        assert_eq!(*again.packed, *outcome.look.packed);
        let twice = perform(&kit, &outcome.look, Work::Fill { stop: Arc::clone(&stop), clicked: 500, color: 3 });
        assert!(Arc::ptr_eq(&twice.look.paint, &outcome.look.paint));
    }

    #[test]
    fn a_stroke_changes_only_its_neighborhood_and_keeps_the_rest() {
        let (kit, look) = started();
        let face = (0..kit.surface().centers.len()).min_by(|a, b| kit.surface().centers[*a][1].total_cmp(&kit.surface().centers[*b][1])).expect("a face") as u32;
        let stroke = Stroke { points: vec![(face, kit.surface().centers[face as usize])], radius: 2.0, color: 2 };
        let outcome = perform(&kit, &look, Work::Stroke(stroke));
        let back = kit.surface().centers.iter().position(|center| center[1] > 19.0).expect("the back");
        assert_eq!((main_shade(&outcome.look.raw[face as usize]), outcome.look.raw[back]), (2, [0; 4]));
    }

    #[test]
    fn a_mouth_needs_no_partner_and_moving_it_starts_from_before() {
        let (kit, look) = started();
        let front = |x: f32| {
            let away = |face: &usize| (kit.surface().centers[*face][0] - x).hypot(kit.surface().centers[*face][2]) + kit.surface().centers[*face][1].max(0.0) * 9.0;
            (0..kit.surface().centers.len()).min_by(|a, b| away(a).total_cmp(&away(b))).expect("a face") as u32
        };
        let first = Spot::new(kit.surface(), front(0.0), kit.surface().centers[front(0.0) as usize], 6.0, [0.0, 0.0, 1.0]);
        let placed = Placed { kind: Sticker::Mouth, before: look.clone(), gesture: 1, first, pair: None, second: None, size: 6.0 };
        let put = |placed: Placed, change: Move| perform(&kit, &look, Work::Stick { placed, change, colors: [2, 2] });
        let center = |x: f32| kit.surface().centers[front(x) as usize];
        let one = put(placed, Move::New { face: front(0.0), center: center(0.0) });
        assert!(one.has_partner && one.look.colors().contains(&ColorId(2)));
        let two = put(one.placed.expect("placed"), Move::Both { face: front(12.0), center: center(12.0) });
        let painted = |look: &Look, x: f32| kit.surface().centers.iter().zip(look.raw.iter()).any(|(at, shades)| (at[0] - x).abs() < 1.5 && at[1] < 0.0 && shades.contains(&2));
        assert!(painted(&two.look, 12.0) && !painted(&two.look, 0.0));
    }

    #[test]
    fn a_leftover_that_stayed_is_offered_for_cleaning_until_it_is_painted() {
        let (kit, look) = started();
        let centers = &kit.surface().centers;
        let patch: Vec<u32> = (0..centers.len() as u32).filter(|face| centers[*face as usize][0] > 19.6).collect();
        let drawn = perform(&kit, &look, Work::Changes(Arc::new(patch.iter().map(|face| (*face, [2; 4])).collect()))).look;
        let left = Arc::new(patch.iter().map(|face| (*face, [4; 4])).collect::<Vec<_>>());
        let offered = Look { left, meant: look.meant.clone(), ..drawn.clone() };
        let found = review(&kit, &offered, 1.0);
        assert!(found.specks.iter().any(|speck| speck.color == 2) && patch.iter().all(|face| found.changes.contains(&(*face, [4; 4]))));
        assert!(!review(&kit, &Look { left: Arc::default(), ..offered.clone() }, 1.0).changes.contains(&(patch[0], [4; 4])));
        let kept = perform(&kit, &offered, Work::Stroke(Stroke { points: patch.iter().map(|face| (*face, centers[*face as usize])).collect(), radius: 4.0, color: 3 })).look;
        assert!(!review(&kit, &kept, 1.0).changes.iter().any(|(_, new)| *new == [4; 4]));
    }

    #[test]
    #[ignore = "needs a real painted file in THREEDY_REAL_FILE"]
    fn hair_of_a_real_figure_is_offered_whole() {
        let path = std::env::var("THREEDY_REAL_FILE").expect("a file");
        let document = slicer_threemf::load(slicer_package::Package::read(std::path::Path::new(&path)).unwrap()).unwrap().document;
        let (object, part) = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part))).max_by_key(|(_, part)| part.mesh.triangles.len()).unwrap();
        let placement = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == object.id).unwrap();
        let base = part.color.unwrap_or(object.color).0;
        let same = Same::new(base, &placement.color_map);
        let kit = Kit::new(&part.mesh, &part.paint, &same).with_details(1.0);
        let look = Look::read(&kit, Arc::clone(&part.paint), base, same);
        let shades = look.shades();
        let mut offers = Vec::new();
        let mut seen = vec![false; shades.len()];
        for face in 0..shades.len() as u32 {
            if seen[face as usize] {
                continue;
            }
            let island = kit.island(&shades, face);
            island.iter().for_each(|face| seen[*face as usize] = true);
            let area = |faces: &mut dyn Iterator<Item = u32>| faces.map(|face| kit.surface().areas[face as usize]).sum::<f32>();
            if area(&mut island.iter().copied()) < 100.0 {
                continue;
            }
            if let Some(taken) = inside(&kit, &look, face) {
                let after = perform(&kit, &look, Work::Changes(Arc::clone(&taken.changes))).look;
                println!("offered {} patches, {:.0} mm2 in {:.0} mm2, now {}", taken.patches, area(&mut taken.changes.iter().map(|(face, _)| *face)), area(&mut island.iter().copied()), kit.island(&after.shades(), face).len() - island.len());
                offers.push(taken);
            }
        }
        assert!(offers.iter().any(|taken| taken.patches >= 20));
    }

    #[test]
    fn a_growing_color_goes_around_finished_paint_and_eyes() {
        let (kit, look) = started();
        let whole = stop_at(&kit, 500, "last");
        let near = (0..kit.surface().centers.len()).min_by(|a, b| kit.surface().centers[*a][1].total_cmp(&kit.surface().centers[*b][1])).expect("a face") as u32;
        let stroke = |face: u32, radius: f32, color: u8| Work::Stroke(Stroke { points: vec![(face, kit.surface().centers[face as usize])], radius, color });
        let face = perform(&kit, &look, stroke(near, 6.0, 4)).look;
        let far = kit.surface().centers.iter().position(|center| center[1] > 19.0).expect("the back") as u32;
        let hair = perform(&kit, &face, Work::Fill { stop: Arc::clone(&whole), clicked: far, color: 2 }).look;
        let quarters = |look: &Look| look.packed.iter().flat_map(|packed| packed.to_le_bytes()).collect::<Vec<_>>();
        assert!(quarters(&face).iter().zip(quarters(&hair)).all(|(before, after)| if *before == 4 { after == 4 } else { after == 2 }));
        assert!(hair.colors().contains(&ColorId(4)) && hair.colors().contains(&ColorId(2)));
        let direct = perform(&kit, &hair, Work::Fill { stop: Arc::clone(&whole), clicked: near, color: 3 }).look;
        assert!(!direct.colors().contains(&ColorId(4)) && direct.colors().contains(&ColorId(2)) && direct.colors().contains(&ColorId(3)));
    }

    #[test]
    fn the_light_in_an_eye_is_kept_when_the_hair_grows() {
        let (kit, look) = started();
        let near = (0..kit.surface().centers.len()).min_by(|a, b| kit.surface().centers[*a][1].total_cmp(&kit.surface().centers[*b][1])).expect("a face") as u32;
        let center = kit.surface().centers[near as usize];
        let placed = Placed { kind: Sticker::Eyes, before: look.clone(), gesture: 1, first: spot(&kit, near, center, 8.0), pair: None, second: None, size: 8.0 };
        let eye = perform(&kit, &look, Work::Stick { placed, change: Move::New { face: near, center }, colors: [2, 1] }).look;
        let far = kit.surface().centers.iter().position(|center| center[1] > 19.0).expect("the back") as u32;
        let whole = stop_at(&kit, far as usize, "last");
        let hair = perform(&kit, &eye, Work::Fill { stop: Arc::clone(&whole), clicked: far, color: 3 }).look;
        let light = hair.shades().iter().flatten().filter(|shade| **shade == 1).count();
        assert!(light > 0 && hair.colors().contains(&ColorId(2)) && hair.colors().contains(&ColorId(3)));
    }

    fn face_near(kit: &Kit, axis: usize, side: f32) -> u32 {
        (0..kit.surface().centers.len()).max_by(|a, b| (kit.surface().centers[*a][axis] * side).total_cmp(&(kit.surface().centers[*b][axis] * side))).expect("a face") as u32
    }

    fn dab(kit: &Kit, face: u32, radius: f32, color: u8) -> Work {
        Work::Stroke(Stroke { points: vec![(face, kit.surface().centers[face as usize])], radius, color })
    }

    #[test]
    fn finished_paint_is_still_finished_when_the_piece_is_opened_again() {
        let (kit, look) = started();
        let (front, back) = (face_near(&kit, 1, -1.0), face_near(&kit, 1, 1.0));
        let whole = |kit: &Kit, face: u32| stop_at(kit, face as usize, "last");
        let same_as_base = perform(&kit, &look, Work::Fill { stop: stop_at(&kit, front as usize, "first"), clicked: front, color: 1 }).look;
        assert!(same_as_base.paint.color == look.paint.color && same_as_base.paint != look.paint);
        let face = perform(&kit, &same_as_base, dab(&kit, front, 6.0, 4)).look;
        let again = Kit::new(&ball(), &face.paint, &plain()).with_details(1.0);
        let opened = Look::read(&again, Arc::clone(&face.paint), 1, plain());
        assert_eq!(*opened.meant, *face.meant);
        let hair = perform(&again, &opened, Work::Fill { stop: whole(&again, back), clicked: back, color: 2 }).look;
        let quarters = |look: &Look| look.shades().into_iter().flatten().collect::<Vec<_>>();
        assert!(quarters(&opened).iter().zip(quarters(&hair)).all(|(before, after)| *before != 4 || after == 4));
        let direct = perform(&again, &hair, dab(&again, front, 3.0, 3)).look;
        assert!(direct.colors().contains(&ColorId(3)));
        let undone = Look::read(&again, Arc::clone(&opened.paint), 1, plain());
        assert_eq!((&*undone.packed, &*undone.meant), (&*opened.packed, &*opened.meant));
    }

    #[test]
    fn small_details_of_another_program_are_kept_and_large_areas_are_not() {
        let (kit, look) = started();
        let (front, back) = (face_near(&kit, 1, -1.0), face_near(&kit, 1, 1.0));
        let eye = perform(&kit, &look, dab(&kit, front, 2.0, 4)).look;
        let half = perform(&kit, &eye, dab(&kit, face_near(&kit, 2, 1.0), 14.0, 5)).look;
        let foreign = Arc::new(PartPaint { finished: slicer_model::Paint::default(), ..PartPaint::clone(&half.paint) });
        let opened_kit = Kit::new(&ball(), &foreign, &plain()).with_details(1.0);
        let opened = Look::read(&opened_kit, foreign, 1, plain());
        assert!(opened.meant.iter().all(|meant| *meant == 0));
        let whole = stop_at(&opened_kit, back as usize, "last");
        let hair = perform(&opened_kit, &opened, Work::Fill { stop: Arc::clone(&whole), clicked: back, color: 2 }).look;
        assert_eq!(hair.colors().into_iter().collect::<Vec<_>>(), [ColorId(2), ColorId(4)]);
        let direct = perform(&opened_kit, &opened, Work::Fill { stop: Arc::clone(&whole), clicked: front, color: 3 }).look;
        assert!(!direct.shades().iter().any(|shades| main_shade(shades) == 4));
    }

    #[test]
    fn a_stain_cleaned_inside_a_finished_area_is_finished_too() {
        let (kit, look) = started();
        let (front, back) = (face_near(&kit, 1, -1.0), face_near(&kit, 1, 1.0));
        let face = perform(&kit, &look, dab(&kit, front, 8.0, 4)).look;
        let stain = perform(&kit, &face, dab(&kit, front, 1.5, 5)).look;
        let changes: Vec<(u32, Shades)> = stain.shades().iter().enumerate().filter(|(_, shades)| shades.contains(&5)).map(|(face, _)| (face as u32, [4; 4])).collect();
        let marks = PartPaint { finished: slicer_paint::finish(kit.surface(), &stain.shades().iter().zip(stain.meant.iter()).map(|(shades, meant)| if shades.contains(&5) { 0 } else { *meant }).collect::<Vec<_>>(), &stain.paint.finished), ..PartPaint::clone(&stain.paint) };
        let cleaned = perform(&kit, &Look::read(&kit, Arc::new(marks), 1, plain()), Work::Changes(Arc::new(changes))).look;
        let whole = stop_at(&kit, back as usize, "last");
        let hair = perform(&kit, &cleaned, Work::Fill { stop: Arc::clone(&whole), clicked: back, color: 2 }).look;
        assert_eq!(main_shade(&hair.shades()[front as usize]), 4);
    }

    #[test]
    fn colors_on_the_same_roll_count_as_one() {
        let slots = BTreeMap::from([(ColorId(1), SlotIndex(0)), (ColorId(4), SlotIndex(0)), (ColorId(5), SlotIndex(2))]);
        let same = Same::new(4, &slots);
        assert_eq!(same.of([0, 1, 4, 5]), [1, 1, 1, 5]);
        assert_eq!(same.of([9; 4]), [9; 4]);
    }

    #[test]
    fn a_second_eye_can_be_placed_by_hand() {
        let (kit, look) = started();
        let near = |x: f32| (0..kit.surface().centers.len()).min_by(|a, b| {
            let away = |face: usize| (kit.surface().centers[face][0] - x).hypot(kit.surface().centers[face][2] - 5.0) + kit.surface().centers[face][1].max(0.0) * 9.0;
            away(*a).total_cmp(&away(*b))
        }).expect("a face") as u32;
        let place = |x: f32| (near(x), kit.surface().centers[near(x) as usize]);
        let first = spot(&kit, place(-6.0).0, place(-6.0).1, 4.0);
        let placed = Placed { kind: Sticker::Eyes, before: look.clone(), gesture: 1, first, pair: None, second: None, size: 4.0 };
        let (face, center) = place(6.0);
        let done = perform(&kit, &look, Work::Stick { placed, change: Move::Partner { face, center }, colors: [2, 3] });
        assert!(done.has_partner);
        for x in [-6.0, 6.0] {
            let has_eye = kit.surface().centers.iter().zip(done.look.raw.iter()).any(|(at, shades)| (at[0] - x).abs() < 2.0 && at[1] < 0.0 && shades.contains(&2));
            assert!(has_eye, "{x}");
        }
    }
}
