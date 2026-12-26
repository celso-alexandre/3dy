use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hasher;
use std::path::Path;
use std::sync::Arc;

use slicer_editor::{Batch, Editor, Origin};
use slicer_model::{
    Color, ColorId, Document, DocumentId, Machine, Mesh, Object, ObjectId, Paint, PaletteSlot, Part, PartId, PartKind, PartPaint, Placement,
    PlacementId, Plate, PlateId, PlateSettings, Profile, ProfileId, ProfileKind, ProfileUse, Purge, Settings, SlotIndex, Transform,
};
use slicer_package::paint::states;
use slicer_paint::{Cleanup, Surface, canvas, clean};
use slicer_profiles::{Target, retarget};

use crate::palette::{self, Palette};
use crate::raw::{Raw, Rgb};
use crate::repair::{Repairs, repair};
use crate::side::{Side, onto, as_drawn};
use crate::stl::{self, Mixer};
use crate::units::Units;
use crate::vector::{Point, length, subtract, turn};
use crate::{ImportError, Kind, Note, Reader, beside, glb, obj};

const AS_DRAWN: f64 = 0.25;
const LYING_ON_ITS_BACK: f64 = 0.22;
const CORNER_DETAIL: f64 = 0.35;
const PICTURE_DETAIL: f64 = 0.3;
pub(crate) const MOST_SAMPLES: f64 = 60e6;
const MOST_COARSENINGS: usize = 30;
const LARGEST_FILE: u64 = 4 << 30;
const SMALLEST_SIZE: f64 = 0.01;
const LARGEST_SIZE: f64 = 20_000.0;
const PLAIN: Rgb = [255; 3];

#[derive(Clone, Debug)]
pub struct Options<'a> {
    pub target: &'a Target,
    pub machines: &'a [Machine],
    pub units: Option<Units>,
    pub most_colors: Option<usize>,
    pub keeps_side: bool,
    pub photo: Option<&'a crate::Photo>,
    pub is_shell: bool,
}

impl<'a> Options<'a> {
    pub fn new(target: &'a Target, machines: &'a [Machine]) -> Self {
        Self { target, machines, units: None, most_colors: None, keeps_side: false, photo: None, is_shell: false }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Report {
    pub kind: Kind,
    pub units: Units,
    pub written_size: Point,
    pub size: Point,
    pub triangles: usize,
    pub repairs: Repairs,
    pub notes: Vec<Note>,
    pub side: Option<Side>,
    pub was_turned: bool,
    pub colors_found: usize,
    pub colors: usize,
    pub specks_removed: usize,
    pub fits_the_bed: bool,
    pub filled: Option<crate::Filled>,
}

#[derive(Debug)]
pub struct Imported {
    pub document: Document,
    pub report: Report,
}

pub fn open(path: &Path, options: &Options) -> Result<Imported, ImportError> {
    let kind = Kind::of(path).ok_or(ImportError::NotThisKind)?;
    let details = std::fs::metadata(path).map_err(|_| ImportError::Unreadable)?;
    if !details.is_file() {
        return Err(ImportError::Unreadable);
    }
    if details.len() > LARGEST_FILE {
        return Err(ImportError::TooLarge);
    }
    let bytes = slicer_package::door::read(path).map_err(|_| ImportError::Unreadable)?;
    let name = path.file_stem().unwrap_or_default().to_string_lossy();
    from_bytes(&name, kind, &bytes, &beside(path), options)
}

pub fn made(name: &str, bytes: &[u8], longest_side: f64, photo: Option<&crate::Photo>, options: &Options) -> Result<Imported, ImportError> {
    let options = Options { units: Some(Units::NoUnit { height: longest_side }), keeps_side: true, photo, is_shell: true, ..options.clone() };
    from_bytes(name, Kind::Glb, bytes, &|_| None, &options)
}

pub fn sketch(bytes: &[u8], longest_side: f64) -> Result<Mesh, ImportError> {
    let raw = glb::read(bytes, &|_| None, &mut Vec::new())?;
    let [low, high] = raw.bounds().ok_or(ImportError::Empty)?;
    let longest = subtract(high, low).into_iter().fold(0.0, f64::max);
    if longest <= 0.0 {
        return Err(ImportError::Empty);
    }
    let (factor, base) = (longest_side / longest, [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0, low[2]]);
    let vertices = raw.points.iter().map(|point| subtract(*point, base).map(|value| (value * factor) as f32)).collect();
    Ok(Mesh { vertices, triangles: raw.triangles })
}

pub(crate) fn from_bytes(name: &str, kind: Kind, bytes: &[u8], files: Reader, options: &Options) -> Result<Imported, ImportError> {
    let mut notes = Vec::new();
    let mut raw = match kind {
        Kind::Stl => stl::read(bytes, &mut notes)?,
        Kind::Obj => obj::read(bytes, files, &mut notes)?,
        Kind::Glb => glb::read(bytes, files, &mut notes)?,
    };
    if let Some(photo) = options.photo {
        crate::likeness::straighten(&mut raw, photo);
    }
    let is_figure = options.photo.is_some_and(|photo| crate::likeness::match_photo(&mut raw, photo));
    let [low, high] = raw.bounds().ok_or(ImportError::Empty)?;
    let written_size = subtract(high, low);
    if length(written_size) <= 0.0 {
        return Err(ImportError::Empty);
    }
    raw.points.iter_mut().for_each(|point| *point = subtract(*point, low));
    let units = options.units.unwrap_or_else(|| Units::guess(kind, written_size, raw.volume(), raw.triangles.len()));
    let factor = units.factor(written_size);
    let longest = written_size.into_iter().fold(0.0, f64::max) * factor;
    if longest < SMALLEST_SIZE {
        return Err(ImportError::Empty);
    }
    if longest > LARGEST_SIZE {
        return Err(ImportError::Refused(format!("the model is {longest:.0} mm long")));
    }
    raw.points.iter_mut().flatten().for_each(|value| *value *= factor);
    let filled = if options.is_shell { crate::solid::fill(&mut raw) } else { None };
    let repairs = repair(&mut raw);
    if raw.triangles.is_empty() {
        return Err(ImportError::Empty);
    }
    let mut preferred = vec![([0.0, 0.0, -1.0], AS_DRAWN)];
    if kind == Kind::Obj {
        preferred.push(([0.0, -1.0, 0.0], LYING_ON_ITS_BACK));
    }
    let side = as_drawn(raw.triangles.len(), |triangle| raw.corners(triangle), &preferred).filter(|_| !options.keeps_side);
    let was_turned = side.is_some_and(|side| side.down[2] > -0.9995);
    if let Some(side) = side.filter(|_| was_turned) {
        let matrix = onto(&side);
        raw.points.iter_mut().for_each(|point| *point = turn(*point, &matrix));
    }
    let [low, high] = raw.bounds().ok_or(ImportError::Empty)?;
    let base = [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0, low[2]];
    let mesh = Mesh {
        vertices: raw.points.iter().map(|point| subtract(*point, base).map(|value| value as f32)).collect(),
        triangles: raw.triangles.clone(),
    };
    let size = subtract(high, low);
    let most = options.most_colors.unwrap_or(options.target.machine.places.len()).clamp(1, 32);
    let palette = raw.has_colors().then(|| palette::find(&raw, most, is_figure));
    let (color, specks_removed) = palette.as_ref().map_or_else(Default::default, |palette| {
        let states: Vec<u8> = (1..=palette.colors.len().max(1) as u8).collect();
        painted(&raw, &mesh, palette, &states, 1, |_| None)
    });
    let texture = crate::texture::kept(&raw, most);
    let colors = palette.as_ref().map_or_else(|| vec![PLAIN], |palette| palette.colors.clone());
    let colors_found = palette.as_ref().map_or(0, |palette| palette.found);
    let shown = if name.trim().is_empty() { raw.name.as_str() } else { name.trim() };
    let document = document(shown, mesh, PartPaint { color, texture: texture.map(Arc::new), ..PartPaint::default() }, &colors, options)?;
    let bed = options.target.machine.bed;
    let report = Report {
        kind,
        units,
        written_size,
        size,
        triangles: raw.triangles.len(),
        repairs,
        notes,
        side,
        was_turned,
        colors_found,
        colors: document.plates[0].settings.palette.len(),
        specks_removed,
        filled,
        fits_the_bed: (0..3).all(|axis| size[axis] <= f64::from(bed[axis])),
    };
    Ok(Imported { document, report })
}

fn is_picture(raw: &Raw, triangle: usize) -> bool {
    raw.textured.get(triangle).is_some_and(|textured| textured.picture.is_some())
}

pub(crate) fn depths(raw: &Raw) -> Vec<u8> {
    let has_pictures = !raw.textured.is_empty();
    let detail = if has_pictures {
        let area: f64 = (0..raw.triangles.len()).map(|triangle| length(crate::vector::area_vector(raw.corners(triangle)))).sum();
        PICTURE_DETAIL.max((4.0 * area / MOST_SAMPLES).sqrt())
    } else {
        CORNER_DETAIL
    };
    let is_picture = |triangle: usize| is_picture(raw, triangle);
    let longest = |triangle: usize| {
        let [a, b, c] = raw.corners(triangle);
        length(subtract(a, b)).max(length(subtract(b, c))).max(length(subtract(c, a)))
    };
    let depth = |triangle: usize, detail: f64| (longest(triangle) / detail).log2().ceil().clamp(if is_picture(triangle) { 0.0 } else { 1.0 }, 7.0) as u8;
    let is_mixed = |triangle: usize| is_picture(triangle) || raw.colors[triangle].iter().any(|color| *color != raw.colors[triangle][0]);
    let mixed: Vec<usize> = (0..raw.triangles.len()).filter(|triangle| is_mixed(*triangle)).collect();
    let mut detail = detail;
    for _ in 0..MOST_COARSENINGS {
        let samples: f64 = mixed.iter().map(|triangle| 4f64.powi(i32::from(depth(*triangle, detail)))).sum();
        if samples <= MOST_SAMPLES {
            break;
        }
        detail *= 1.4;
    }
    let mut depths = vec![0; raw.triangles.len()];
    mixed.into_iter().for_each(|triangle| depths[triangle] = depth(triangle, detail));
    depths
}

pub(crate) fn painted<'a>(raw: &Raw, mesh: &Mesh, palette: &Palette, states: &[u8], plain: u8, keep: impl Fn(usize) -> Option<&'a str>) -> (Paint, usize) {
    if palette.colors.len() < 2 && states.first() == Some(&plain) {
        return (Paint::default(), 0);
    }
    let table: Vec<u8> = (0..1usize << 15)
        .map(|key| palette.index([key >> 10 & 31, key >> 5 & 31, key & 31].map(|value| (value << 3 | value >> 2) as u8)))
        .collect();
    let index = |color: Rgb| match palette.is_exact {
        true => palette.colors.iter().position(|known| *known == color).unwrap_or(0) as u8,
        false => table[usize::from(color[0] >> 3) << 10 | usize::from(color[1] >> 3) << 5 | usize::from(color[2] >> 3)],
    };
    let state = |index: u8| states.get(usize::from(index)).copied().filter(|state| *state != plain).unwrap_or(0);
    let whole: Vec<String> = (0..palette.colors.len() as u8).map(|index| canvas::tree(0, |_| state(index))).collect();
    let depths = depths(raw);
    let mut color = Paint::default();
    for triangle in 0..raw.triangles.len() {
        if let Some(text) = keep(triangle) {
            color.set(triangle, text);
            continue;
        }
        let is_picture = is_picture(raw, triangle);
        let labels = raw.colors[triangle].map(index);
        if !is_picture && labels[0] == labels[1] && labels[1] == labels[2] {
            color.set(triangle, &whole[usize::from(labels[0])]);
            continue;
        }
        color.set(triangle, &canvas::tree(depths[triangle], |shares| state(index(raw.color(triangle, shares)))));
    }
    if palette.is_exact {
        return (color, 0);
    }
    let surface = Surface::new(mesh);
    let mut before = canvas::read(&surface, &color);
    before.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = plain);
    let cleaned = clean(&surface, &before, &Cleanup::default());
    let restored = |shades: &[[u8; 4]]| -> Vec<[u8; 4]> { shades.iter().map(|four| four.map(|shade| if shade == plain { 0 } else { shade })).collect() };
    let mut result = canvas::write(&surface, &restored(&cleaned.shades), &restored(&before), &color);
    for triangle in 0..raw.triangles.len() {
        if let Some(text) = keep(triangle) {
            result.set(triangle, text);
        }
    }
    (result, cleaned.specks.len())
}

fn number(document: &Mesh) -> String {
    let mut state = Mixer::default();
    for vertex in &document.vertices {
        vertex.iter().for_each(|value| state.write(&value.to_bits().to_le_bytes()));
    }
    format!("{:016x}{:x}", state.finish(), document.triangles.len())
}

fn blank(kind: ProfileKind) -> (ProfileId, Profile) {
    let name = match kind {
        ProfileKind::Printer => "blank printer",
        ProfileKind::Process => "blank process",
        ProfileKind::Filament => "blank filament",
    };
    let profile = Profile { kind, name: String::new(), source: String::new(), source_version: String::new(), values: Settings::new() };
    (ProfileId(name.to_owned()), profile)
}

fn document(name: &str, mesh: Mesh, paint: PartPaint, colors: &[Rgb], options: &Options) -> Result<Document, ImportError> {
    let used: BTreeSet<u8> = {
        let mut used: BTreeSet<u8> = paint.color.used_texts().filter_map(|text| states(text).ok()).flatten().filter(|state| *state > 0).collect();
        used.insert(1);
        used.into_iter().filter(|state| usize::from(*state) <= colors.len()).collect()
    };
    let mut document = bare(number(&mesh), used.iter().map(|state| colors[usize::from(*state) - 1]));
    let bed = options.target.machine.bed;
    let object = Object {
        id: ObjectId("o1".to_owned()),
        name: name.to_owned(),
        color: ColorId(1),
        parts: vec![Part {
            id: PartId("a1".to_owned()),
            name: name.to_owned(),
            kind: PartKind::Normal,
            mesh: Arc::new(mesh),
            paint: Arc::new(paint),
            transform: Transform::IDENTITY,
            color: None,
            overrides: Settings::new(),
            source: None,
        }],
        overrides: Settings::new(),
        reserved_colors: BTreeSet::new(),
        source: None,
    };
    let mut transform = Transform::IDENTITY;
    (transform.0[9], transform.0[10]) = (f64::from(bed[0]) / 2.0, f64::from(bed[1]) / 2.0);
    let placement = Placement {
        id: PlacementId("s1".to_owned()),
        object: object.id.clone(),
        transform,
        printable: true,
        color_map: used.iter().zip(0..).map(|(state, slot)| (ColorId(*state), SlotIndex(slot))).collect(),
    };
    document.plates[0].placements.push(placement);
    document.objects.insert(object.id.clone(), object);
    normal(document, options.target, options.machines)
}

pub fn empty(options: &Options) -> Result<Document, ImportError> {
    normal(bare(String::new(), [PLAIN]), options.target, options.machines)
}

fn bare(id: String, colors: impl IntoIterator<Item = Rgb>) -> Document {
    let plain = |kind| ProfileUse { profile: blank(kind).0, changes: Settings::new() };
    let palette = colors.into_iter().map(|[red, green, blue]| {
        let color = Color { red, green, blue, alpha: 255 };
        PaletteSlot { color, name: String::new(), feeder_place: None, filament: plain(ProfileKind::Filament) }
    });
    let settings = PlateSettings {
        printer: plain(ProfileKind::Printer),
        process: plain(ProfileKind::Process),
        plate_type: String::new(),
        palette: palette.collect(),
        purge: Purge { multiplier: "1".to_owned(), volumes: Vec::new(), into_infill: true, into_objects: false, into_support: true },
    };
    let plate = Plate {
        id: PlateId("p1".to_owned()),
        label: String::new(),
        machine: None,
        settings,
        reserved_slots: BTreeSet::new(),
        copied_from: Vec::new(),
        accepted: Vec::new(),
        placements: Vec::new(),
    };
    Document {
        id: DocumentId(id),
        objects: BTreeMap::new(),
        profiles: [ProfileKind::Printer, ProfileKind::Process, ProfileKind::Filament].map(blank).into(),
        plates: vec![plate],
        unplaced: Vec::new(),
        detached: Vec::new(),
        shelf: Vec::new(),
        units: BTreeMap::new(),
    }
}

pub fn normal(document: Document, target: &Target, machines: &[Machine]) -> Result<Document, ImportError> {
    let refused = |reason: String| ImportError::Refused(reason);
    let mut editor = Editor::new(document);
    editor.set_machines(machines.to_vec());
    let plates: Vec<PlateId> = editor.document().plates.iter().map(|plate| plate.id.clone()).collect();
    for plate in plates {
        let settings = retarget(editor.document(), &plate, target).map_err(|error| refused(format!("{error:?}")))?;
        editor.run(Batch::new(Origin::Person, "", settings.commands(&plate))).map_err(|error| refused(format!("{:?}", error.kind)))?;
    }
    let mut document = editor.document().clone();
    let used: HashMap<ProfileId, ()> = document
        .plates
        .iter()
        .flat_map(|plate| [&plate.settings.printer, &plate.settings.process].into_iter().chain(plate.settings.palette.iter().map(|slot| &slot.filament)))
        .chain(document.shelf.iter().map(|slot| &slot.filament))
        .map(|used| (used.profile.clone(), ()))
        .collect();
    document.profiles.retain(|id, _| used.contains_key(id));
    Ok(document)
}
