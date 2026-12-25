use std::collections::BTreeMap;
use std::sync::Arc;

use glam::{DVec2, DVec3};
use slicer_mcp::{Area, BrushAction, BrushNote, BrushProblem, BrushRequest, Brushed, Control, EyeColors, Partner, Prepared, Sticker, numbered_parts, prepare_mesh};
use slicer_model::{ColorId, Object, Paint};
use slicer_paint::{Cleanup, Eye, Layer, Outline, Pair, Parts, Pull, Rims, Shades, Spot, Stroke, along, canvas, clean_with, finished, main_shade, repair, spread};

use crate::picture::{PictureMap, Shown};

const EYE_SHARE: f64 = 0.86;
const SMOOTHING: f32 = 1.2;
const MOST_POINTS: usize = 3000;
const MOST_DABS: usize = 4000;

struct Canvas {
    index: usize,
    base: u8,
    scale: f64,
    prepared: Arc<Prepared>,
    paint: Paint,
    raw: Vec<Shades>,
    shades: Vec<Shades>,
}

struct Point {
    shown: usize,
    face: u32,
    at: [f32; 3],
}

fn base(object: &Object, part: usize) -> u8 {
    object.parts[part].color.filter(|color| color.0 != 0).unwrap_or(object.color).0
}

fn filled(raw: &[Shades], base: u8) -> Vec<Shades> {
    raw.iter().map(|shades| shades.map(|shade| if shade == 0 { base } else { shade })).collect()
}

impl Canvas {
    fn new(request: &BrushRequest, index: usize, scale: f64) -> Self {
        let prepared = prepare_mesh(&request.object.parts[index].mesh);
        let paint = request.painted.parts[index].paint.color.clone();
        let base = base(&request.painted, index);
        let raw = canvas::read(&prepared.surface, &paint);
        let shades = filled(&raw, base);
        Self { index, base, scale, prepared, paint, raw, shades }
    }

    fn changed(&self, changes: &[(u32, Shades)], only: &[ColorId]) -> Paint {
        let mut raw = self.raw.clone();
        for (face, new) in changes {
            let known = self.shades[*face as usize];
            for (corner, shade) in raw[*face as usize].iter_mut().enumerate() {
                let is_wanted = only.is_empty() || only.contains(&ColorId(known[corner]));
                if is_wanted && known[corner] != new[corner] {
                    *shade = new[corner];
                }
            }
        }
        canvas::write(&self.prepared.surface, &raw, &self.raw, &self.paint)
    }

    fn with_rims(&self, request: &BrushRequest, mut changes: Vec<(u32, Shades)>, rims: &Rims, result: &mut Brushed) -> Vec<(u32, Shades)> {
        let only = &request.only_on;
        for (face, new) in &mut changes {
            let known = &self.shades[*face as usize];
            *new = std::array::from_fn(|corner| if only.is_empty() || only.contains(&ColorId(known[corner])) { new[corner] } else { known[corner] });
        }
        let protected = finished(&self.prepared.surface, &request.painted.parts[self.index].paint.finished);
        let found = along(&self.prepared.surface, &self.shades, &changes, |face| !protected[face as usize] & 15, rims);
        let square = self.scale * self.scale;
        if found.area > 0.0 || found.undecided_area > 0.0 {
            result.notes.push(BrushNote::TakenAlong { square_millimeters: f64::from(found.area) * square, undecided: f64::from(found.undecided_area) * square });
        }
        changes.retain(|(face, _)| found.changes.binary_search_by_key(face, |(face, _)| *face).is_err());
        changes.extend(found.changes);
        changes
    }

    fn finish(self, map: &PictureMap, request: &BrushRequest, paint: Paint, result: &mut Brushed) {
        let after = filled(&canvas::read(&self.prepared.surface, &paint), self.base);
        let mut areas: BTreeMap<(u8, u8), f64> = BTreeMap::new();
        let mut faces = Vec::new();
        for (face, (old, new)) in self.shades.iter().zip(&after).enumerate() {
            if old == new {
                continue;
            }
            faces.push(face);
            let share = f64::from(self.prepared.surface.areas[face]) * self.scale * self.scale / 4.0;
            for (old, new) in old.iter().zip(new).filter(|(old, new)| old != new) {
                *areas.entry((*old, *new)).or_default() += share;
            }
        }
        let own = map.shown.iter().find(|shown| shown.object == request.object.id && shown.part == request.object.parts[self.index].id);
        if let Some(own) = own {
            let step = (faces.len() / MOST_POINTS).max(1);
            let place = |face: &usize| own.transform.transform_point3(DVec3::from(self.prepared.surface.centers[*face].map(f64::from))).to_array();
            result.points.extend(faces.iter().step_by(step).map(place));
        }
        for ((from, to), area) in areas {
            let (from, to) = (ColorId(from), ColorId(to));
            match result.changed.iter_mut().find(|(first, second, _)| (*first, *second) == (from, to)) {
                Some((.., known)) => *known += area,
                None => result.changed.push((from, to, area)),
            }
        }
        result.parts.push((self.index, paint));
    }
}

struct Studio<'a> {
    map: &'a PictureMap,
    request: &'a BrushRequest,
}

fn scale(shown: &Shown) -> f64 {
    shown.transform.matrix3.determinant().abs().cbrt().max(1e-9)
}

impl Studio<'_> {
    fn part(&self, shown: usize) -> Result<usize, BrushProblem> {
        let own = &self.map.shown[shown];
        if own.object != self.request.object.id {
            return Err(BrushProblem::OtherPiece);
        }
        self.request.object.parts.iter().position(|part| part.id == own.part).ok_or(BrushProblem::PieceChanged)
    }

    fn point(&self, pixel: [f64; 2]) -> Result<Point, BrushProblem> {
        let (shown, leaf, placed) = self.map.hit(pixel[0], pixel[1]).ok_or(BrushProblem::NothingThere)?;
        let part = self.part(shown)?;
        let own = &self.map.shown[shown];
        let at = own.transform.inverse().transform_point3(placed).as_vec3().to_array();
        let prepared = prepare_mesh(&self.request.object.parts[part].mesh);
        let face = prepared.face(own.geometry.triangle(leaf), at).ok_or(BrushProblem::NothingThere)?;
        Ok(Point { shown, face, at })
    }

    fn canvas(&self, shown: usize) -> Result<Canvas, BrushProblem> {
        Ok(Canvas::new(self.request, self.part(shown)?, scale(&self.map.shown[shown])))
    }

    fn line(&self, points: &[[f64; 2]], millimeters: f64, color: u8) -> Result<(usize, Stroke), BrushProblem> {
        let mut found: Vec<Point> = Vec::new();
        let first = points.first().ok_or(BrushProblem::NothingThere)?;
        let mut dabs = vec![*first];
        for pair in points.windows(2) {
            let (from, to) = (DVec2::from(pair[0]), DVec2::from(pair[1]));
            let steps = (from.distance(to) / 3.0).ceil().clamp(1.0, 2000.0) as usize;
            dabs.extend((1..=steps).map(|step| from.lerp(to, step as f64 / steps as f64).to_array()));
        }
        for dab in dabs.into_iter().take(MOST_DABS) {
            if let Ok(point) = self.point(dab) {
                found.push(point);
            }
        }
        let shown = found.first().ok_or(BrushProblem::NothingThere)?.shown;
        let radius = (millimeters / 2.0 / scale(&self.map.shown[shown])) as f32;
        let points = found.into_iter().filter(|point| point.shown == shown).map(|point| (point.face, point.at)).collect();
        Ok((shown, Stroke { points, radius, color }))
    }

    fn parts(&self, numbers: &[usize], color: Option<u8>, result: &mut Brushed) -> Result<(), BrushProblem> {
        let count = self.map.parts.ok_or(BrushProblem::NoPartsShown)?;
        let shown = self.map.shown.iter().find(|shown| shown.object == self.request.object.id).ok_or(BrushProblem::OtherPiece)?;
        let scale = scale(shown);
        let numbered = numbered_parts(&self.request.object, count);
        let last = numbered.last().map_or(0, |part| part.first + part.count);
        if let Some(wrong) = numbers.iter().find(|number| **number == 0 || **number >= last) {
            return Err(BrushProblem::NoSuchPart(*wrong));
        }
        for part in numbered {
            let own: Vec<u32> = numbers.iter().filter(|number| (part.first..part.first + part.count).contains(number)).map(|number| (number - part.first) as u32).collect();
            if own.is_empty() {
                continue;
            }
            let canvas = Canvas::new(self.request, part.index, scale);
            let shade = color.unwrap_or(canvas.base);
            let faces = part.numbers.iter().enumerate().filter(|(_, number)| own.contains(number));
            let changes: Vec<(u32, Shades)> = faces.map(|(face, _)| (face as u32, [shade; 4])).collect();
            let changes = canvas.with_rims(self.request, changes, &Rims::of_area(scale as f32), result);
            let paint = canvas.changed(&changes, &self.request.only_on);
            canvas.finish(self.map, self.request, paint, result);
        }
        Ok(())
    }

    fn stick(&self, pixel: [f64; 2], millimeters: f64, (sticker, wide, partner): (Sticker, Option<f64>, Partner), result: &mut Brushed) -> Result<(), BrushProblem> {
        let point = self.point(pixel)?;
        let canvas = self.canvas(point.shown)?;
        let own = &self.map.shown[point.shown];
        let camera = self.map.panel_at(pixel[0], pixel[1]).ok_or(BrushProblem::NothingThere)?.camera;
        let up = own.transform.matrix3.inverse().mul_vec3(camera.up()).normalize_or(DVec3::Z).as_vec3().to_array();
        let size = (millimeters / canvas.scale) as f32;
        let wide = |share: f64| (wide.unwrap_or(millimeters * share) / canvas.scale) as f32;
        let one = |outline: Outline, color: ColorId| vec![Layer { outline, offset: [0.0; 2], turn: 0.0, color: color.0, is_mirrored: true }];
        let layers = match sticker {
            Sticker::Eyes(EyeColors { pupil, white, iris, highlight }) => {
                let number = |color: Option<ColorId>| color.map(|color| color.0);
                let eye = Eye { width: wide(EYE_SHARE), height: size, white: number(white), iris: number(iris), pupil: pupil.0, highlight: number(highlight) };
                let layers = eye.layers();
                let has = |color: Option<ColorId>| color.is_some_and(|color| layers.iter().any(|layer| layer.color == color.0));
                let (no_white, no_iris) = (white.is_some() && !has(white), iris.is_some() && !has(iris));
                if no_white || no_iris {
                    result.notes.push(BrushNote::TooSmall { white: no_white, iris: no_iris });
                }
                layers
            }
            Sticker::Mouth(color) => one(Outline::Arc { width: size, bow: size * 0.3, thickness: (size * 0.12).max(0.6 / canvas.scale as f32) }, color),
            Sticker::Cheeks(color) => one(Outline::Ellipse { width: size, height: size * 0.72 }, color),
            Sticker::Dot(color) => one(Outline::Ellipse { width: wide(1.0), height: size }, color),
        };
        let (surface, mesh) = (&canvas.prepared.surface, &canvas.prepared.mesh);
        let is_eyes = matches!(sticker, Sticker::Eyes(_));
        let is_paired = matches!(sticker, Sticker::Eyes(_) | Sticker::Cheeks(_)) && partner != Partner::Alone;
        let pair = if is_paired { Pair::find(surface, is_eyes.then_some(&canvas.shades[..]), point.face, point.at, size, up) } else { None };
        let first = Spot::new(surface, point.face, point.at, size, up);
        let paint = match (pair, partner) {
            (Some(pair), partner) => {
                let pair = match partner {
                    Partner::At(pixel) => {
                        let second = self.point(pixel)?;
                        pair.with_second(surface, second.face, second.at)
                    }
                    _ => pair,
                };
                if is_eyes {
                    let replaced = pair.replace(surface, mesh, &canvas.paint, &canvas.shades, &layers);
                    if !replaced.leftovers.is_empty() {
                        let area: f32 = replaced.leftovers.iter().map(|found| found.area).sum();
                        let square_millimeters = f64::from(area) * canvas.scale * canvas.scale;
                        result.notes.push(BrushNote::MayBeOldEye { pieces: replaced.leftovers.len(), square_millimeters });
                    }
                    replaced.paint
                } else {
                    let one = pair.first.place(surface, mesh, &canvas.paint, &layers, false);
                    pair.second.place(surface, mesh, &one, &layers, true)
                }
            }
            (None, Partner::At(pixel)) => {
                let second = self.point(pixel)?;
                let second = Spot::new(surface, second.face, second.at, size, up);
                let bare = [&first, &second].into_iter().filter(|_| is_eyes).fold(canvas.shades.clone(), |mut bare, spot| {
                    if let Some(skin) = spot.skin(surface, &bare, size) {
                        spot.erase(surface, &bare, size, skin).into_iter().for_each(|(face, shades)| bare[face as usize] = shades);
                    }
                    bare
                });
                let cleaned = canvas::write(surface, &bare, &canvas.shades, &canvas.paint);
                second.place(surface, mesh, &first.place(surface, mesh, &cleaned, &layers, false), &layers, true)
            }
            (None, _) if is_paired => {
                result.notes.push(BrushNote::NoPartner);
                return Ok(());
            }
            (None, _) => {
                let mut bare = canvas.shades.clone();
                if let Some(skin) = first.skin(surface, &bare, size).filter(|_| is_eyes) {
                    first.erase(surface, &canvas.shades, size, skin).into_iter().for_each(|(face, shades)| bare[face as usize] = shades);
                }
                first.place(surface, mesh, &canvas::write(surface, &bare, &canvas.shades, &canvas.paint), &layers, false)
            }
        };
        canvas.finish(self.map, self.request, paint, result);
        Ok(())
    }

    fn clean(&self, is_wider: bool, control: &Control, result: &mut Brushed) -> Result<(), BrushProblem> {
        let shown = self.map.shown.iter().find(|shown| shown.object == self.request.object.id).ok_or(BrushProblem::OtherPiece)?;
        let scale = scale(shown);
        let least = Cleanup::default();
        let (length, area) = (scale as f32, (scale * scale) as f32);
        let settings = Cleanup { speck: least.speck / area, smooth: least.smooth, thinnest: least.thinnest / length, least_thin: least.least_thin / area, widen: is_wider };
        let settings = if is_wider { Cleanup { speck: 0.0, smooth: 0.0, ..settings } } else { settings };
        let mut found = [0; 3];
        for (index, _) in self.request.object.parts.iter().enumerate().filter(|(_, part)| part.kind == slicer_model::PartKind::Normal) {
            if control.is_cancelled() {
                break;
            }
            let canvas = Canvas::new(self.request, index, scale);
            let kind: Vec<u8> = canvas.shades.iter().map(main_shade).collect();
            let parts = (!is_wider).then(|| Parts::new(&canvas.prepared.surface, Some(&kind)));
            let cleaned = clean_with(&canvas.prepared.surface, &canvas.shades, &settings, parts.as_ref());
            found[0] += cleaned.specks.len();
            found[1] += cleaned.doubtful.len();
            found[2] += cleaned.thin.len();
            let pairs = canvas.shades.iter().zip(&cleaned.shades).enumerate();
            let changes: Vec<(u32, Shades)> = pairs.filter(|(_, (old, new))| old != new).map(|(face, (_, new))| (face as u32, *new)).collect();
            if !changes.is_empty() {
                let paint = canvas.changed(&changes, &self.request.only_on);
                canvas.finish(self.map, self.request, paint, result);
            }
        }
        result.notes.push(BrushNote::Cleaned { specks: found[0], doubtful: found[1], thin: found[2] });
        Ok(())
    }
}

pub fn paint(map: &PictureMap, request: &BrushRequest, control: &Control) -> Option<Result<Brushed, BrushProblem>> {
    let studio = Studio { map, request };
    let mut result = Brushed::default();
    let done = match (&request.area, &request.action) {
        (Area::Parts(numbers), BrushAction::Color(color)) => studio.parts(numbers, Some(color.0), &mut result),
        (Area::Parts(numbers), BrushAction::Erase) => studio.parts(numbers, None, &mut result),
        (Area::At { pixel, millimeters }, BrushAction::Stick { sticker, wide, partner }) => {
            studio.stick(*pixel, *millimeters, (*sticker, *wide, *partner), &mut result)
        }
        (Area::All, BrushAction::Clean { widen }) => studio.clean(*widen, control, &mut result),
        (Area::Line { points, millimeters }, BrushAction::Color(_) | BrushAction::Erase | BrushAction::Smooth) => {
            let color = if let BrushAction::Color(color) = &request.action { color.0 } else { base(&request.painted, 0) };
            studio.line(points, *millimeters, color).and_then(|(shown, stroke)| {
                let canvas = studio.canvas(shown)?;
                let surface = &canvas.prepared.surface;
                let changes = match request.action {
                    BrushAction::Smooth => repair(surface, &canvas.shades, &stroke, SMOOTHING),
                    _ => canvas.with_rims(request, spread(surface, &canvas.shades, &stroke, &Pull::default()), &Rims::of_stroke(canvas.scale as f32), &mut result),
                };
                let paint = canvas.changed(&changes, &request.only_on);
                canvas.finish(map, request, paint, &mut result);
                Ok(())
            })
        }
        (Area::Spots(_) | Area::Touching(_), _) | (Area::At { .. }, BrushAction::Copy { .. }) => return None,
        _ => Err(BrushProblem::WrongArea),
    };
    Some(done.map(|()| result))
}

pub(crate) fn main_slot(shades: &[Shades], numbers: &[u32], areas: &[f32], count: usize) -> Vec<u8> {
    let mut sums = vec![[0.0_f32; 256]; count];
    for ((shades, number), area) in shades.iter().zip(numbers).zip(areas) {
        if let Some(own) = sums.get_mut(*number as usize) {
            own[usize::from(main_shade(shades))] += area;
        }
    }
    let most = |sums: [f32; 256]| (0..256).max_by(|first, second| sums[*first].total_cmp(&sums[*second])).unwrap_or(0) as u8;
    sums.into_iter().map(most).collect()
}
