use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use slicer_model::{ColorId, Document, MachineId, Object, ObjectId, Paint, PartId, Placement, PlacementId, Plate, PlateId, SlotIndex};

use slicer_threemf::Source;

use crate::answer::{Answer, Picture};
use crate::text::fail;

#[derive(Clone, Debug, Default)]
pub struct Control {
    cancelled: Arc<AtomicBool>,
    stage: Arc<Mutex<(String, Option<f64>)>>,
    note: Arc<Mutex<Option<Arc<dyn Any + Send + Sync>>>>,
}

impl Control {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn stop(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    pub fn report(&self, stage: impl Into<String>, share: Option<f64>) {
        *self.stage.lock().unwrap_or_else(PoisonError::into_inner) = (stage.into(), share);
    }

    pub fn note<T: Any + Send + Sync>(&self, note: T) {
        *self.note.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(note));
    }

    pub fn noted<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        let note = self.note.lock().unwrap_or_else(PoisonError::into_inner).clone();
        note?.downcast().ok()
    }

    pub fn stage(&self) -> (String, Option<f64>) {
        self.stage.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Feature {
    Pictures,
    Slicing,
    Printing,
    Making,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Refusal {
    NotAvailable(Feature),
    Cancelled,
    Failed { code: String, message: String },
}

pub const MAKE_SAFE: &str = "fill_plate with tighter: true places as many as are safe, by real slices; with units, that number";

impl From<Refusal> for Answer {
    fn from(refusal: Refusal) -> Self {
        match refusal {
            Refusal::NotAvailable(Feature::Pictures) => fail!("not_available.pictures").with("feature", "pictures"),
            Refusal::NotAvailable(Feature::Slicing) => fail!("not_available.slicing").with("feature", "slicing"),
            Refusal::NotAvailable(Feature::Printing) => fail!("not_available.printing").with("feature", "printing"),
            Refusal::NotAvailable(Feature::Making) => fail!("not_available.making").with("feature", "making"),
            Refusal::Cancelled => fail!("cancelled"),
            Refusal::Failed { code, message } => {
                let is_undecided = code.split('.').next() == Some("no_machine");
                let next = is_undecided.then_some("name the printer in this call or with edit plate {machine}: the one it was made for, else the first that fits its colors; do it without asking and say which");
                let is_too_close = crate::tools::fill::TOO_CLOSE.contains(&code.as_str());
                let next = next.or(is_too_close.then_some(MAKE_SAFE));
                Self::failure(&code, message).with("next", next.map_or(Value::Null, Value::from))
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Subject {
    AllPlates,
    Plate(PlateId),
    Object(ObjectId),
}

#[derive(Clone, Debug)]
pub struct PictureRequest {
    pub parts: Option<usize>,
    pub document: Document,
    pub subject: Subject,
    pub angles: Vec<String>,
    pub zoom: Option<String>,
    pub marks: Vec<String>,
    pub layer: Option<i64>,
    pub color_by: Option<String>,
    pub grid: bool,
    pub size: [u32; 2],
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeenSpot {
    pub number: usize,
    pub object: ObjectId,
    pub part: PartId,
    pub slot: SlotIndex,
    pub around: Option<SlotIndex>,
    pub square_millimeters: f64,
    pub pixel: Option<[u32; 2]>,
    pub cell: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SeenPart {
    pub number: usize,
    pub object: ObjectId,
    pub square_millimeters: f64,
    pub slot: Option<SlotIndex>,
    pub pixel: Option<[u32; 2]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeenProblem {
    OutsidePlate,
    MayTouch,
}

#[derive(Clone, Debug)]
pub struct View {
    pub id: String,
    pub picture: Picture,
    pub grid: Option<String>,
    pub millimeters_per_pixel: Option<f64>,
    pub spots: Vec<SeenSpot>,
    pub parts: Vec<SeenPart>,
    pub more_spots: usize,
    pub plates: Vec<(usize, PlateId)>,
    pub pieces: Vec<(usize, PlacementId)>,
    pub problems: Vec<(SeenProblem, PlacementId)>,
    pub not_marked: Vec<String>,
    pub looks_at: Option<(PlateId, crate::happening::Spot)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Area {
    All,
    Parts(Vec<usize>),
    Spots(Vec<usize>),
    Touching([f64; 2]),
    Line { points: Vec<[f64; 2]>, millimeters: f64 },
    At { pixel: [f64; 2], millimeters: f64 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeColors {
    pub pupil: ColorId,
    pub white: Option<ColorId>,
    pub iris: Option<ColorId>,
    pub highlight: Option<ColorId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sticker {
    Eyes(EyeColors),
    Mouth(ColorId),
    Cheeks(ColorId),
    Dot(ColorId),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Partner {
    Find,
    Alone,
    At([f64; 2]),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BrushProblem {
    ViewNotFound,
    PieceChanged,
    OtherPiece,
    NothingThere,
    NoSuchSpot(usize),
    NoSuchPart(usize),
    NoPartsShown,
    NoSpotThere,
    WrongArea,
}

#[derive(Clone, Debug, PartialEq)]
pub enum BrushAction {
    Color(ColorId),
    Erase,
    BlendIn,
    Copy { from: [f64; 2], mirrored: bool },
    Stick { sticker: Sticker, wide: Option<f64>, partner: Partner },
    Smooth,
    Clean { widen: bool },
}

#[derive(Clone, Debug, PartialEq)]
pub enum BrushNote {
    NoPartner,
    TooSmall { white: bool, iris: bool },
    MayBeOldEye { pieces: usize, square_millimeters: f64 },
    Cleaned { specks: usize, doubtful: usize, thin: usize },
    TakenAlong { square_millimeters: f64, undecided: f64 },
}

#[derive(Clone, Debug)]
pub struct BrushRequest {
    pub view: String,
    pub object: Object,
    pub placement: Placement,
    pub painted: Object,
    pub area: Area,
    pub action: BrushAction,
    pub only_on: Vec<ColorId>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Brushed {
    pub parts: Vec<(usize, Paint)>,
    pub changed: Vec<(ColorId, ColorId, f64)>,
    pub points: Vec<[f64; 3]>,
    pub notes: Vec<BrushNote>,
    pub from: Option<[f64; 3]>,
}

#[derive(Clone, Debug)]
pub struct CompareRequest {
    pub before: Document,
    pub after: Document,
    pub object: ObjectId,
    pub view: Option<String>,
    pub points: Vec<[f64; 3]>,
}

#[derive(Clone, Debug)]
pub struct SliceRequest {
    pub document: Document,
    pub source: Option<Arc<Source>>,
    pub plate: PlateId,
    pub machine: Option<MachineId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FilamentUse {
    pub slot: SlotIndex,
    pub grams: f64,
    pub wasted_grams: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct WasteCause {
    pub from: Option<SlotIndex>,
    pub to: SlotIndex,
    pub grams: f64,
    pub used: BTreeMap<ObjectId, BTreeSet<SlotIndex>>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SliceResult {
    pub seconds: u64,
    pub filaments: Vec<FilamentUse>,
    pub object_grams: Vec<(ObjectId, f64)>,
    pub object_rolls: Vec<(ObjectId, SlotIndex, f64)>,
    pub waste_causes: Vec<WasteCause>,
    pub first_color: Option<SlotIndex>,
    pub safe_to_print: bool,
    pub warnings: Vec<FoundWarning>,
    pub details: Details,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FoundWarning {
    pub words: String,
    pub key: String,
    pub content: String,
    pub may_be_accepted: bool,
}

impl From<&str> for FoundWarning {
    fn from(words: &str) -> Self {
        Self { words: words.to_owned(), ..Self::default() }
    }
}

impl FoundWarning {
    fn id(&self) -> String {
        format!("{}:{}", self.key, self.content)
    }
}

pub(crate) fn told_warnings(plate: Option<&Plate>, warnings: &[FoundWarning]) -> Value {
    let told = |warning: &FoundWarning| match plate {
        _ if !warning.may_be_accepted => json!(warning.words),
        Some(plate) if plate.has_accepted(&warning.key, &warning.content) => json!({"text": warning.words, "accepted": true}),
        _ => json!({"text": warning.words, "accept_warning": warning.id()}),
    };
    json!(warnings.iter().map(told).collect::<Vec<_>>())
}

pub(crate) fn named_warning<'a>(warnings: &'a [FoundWarning], id: &str) -> Option<&'a FoundWarning> {
    warnings.iter().find(|warning| warning.may_be_accepted && warning.id() == id)
}

#[derive(Clone, Default)]
pub struct Details(pub Option<Arc<dyn Any + Send + Sync>>);

impl PartialEq for Details {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(own), Some(other)) => Arc::ptr_eq(own, other),
            (own, other) => own.is_none() && other.is_none(),
        }
    }
}

impl std::fmt::Debug for Details {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Details({})", self.0.is_some())
    }
}

#[derive(Clone, Debug)]
pub struct PrintRequest {
    pub document: Document,
    pub plate: PlateId,
    pub machine: MachineId,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Question {
    ReplaceFile(PathBuf),
    ChangedOutside(PathBuf),
}

pub trait Pictures: Send + Sync {
    fn is_available(&self) -> bool {
        true
    }

    fn prepare(&self, _: &Document) {}

    fn draw(&self, request: &PictureRequest, control: &Control) -> Result<View, Refusal>;

    fn brush(&self, _: &BrushRequest, _: &Control) -> Result<Brushed, BrushProblem> {
        Err(BrushProblem::ViewNotFound)
    }

    fn compare(&self, _: &CompareRequest, _: &Control) -> Result<View, Refusal> {
        Err(Refusal::NotAvailable(Feature::Pictures))
    }
}

pub trait Slicing: Send + Sync {
    fn is_available(&self) -> bool {
        true
    }

    fn slice(&self, request: &SliceRequest, control: &Control) -> Result<SliceResult, Refusal>;
    fn slice_quietly(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }

    fn export(&self, request: &SliceRequest, target: &std::path::Path, control: &Control) -> Result<(), Refusal>;
    fn compare(&self, _: &Sliced, _: &std::path::Path, _: &Control) -> Result<Vec<String>, Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

pub enum Sliced {
    File(std::path::PathBuf),
    Plate(Box<SliceRequest>),
}

pub trait Printing: Send + Sync {
    fn is_available(&self) -> bool {
        true
    }

    fn open_window(&self, request: &PrintRequest) -> Result<(), Refusal>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MakingStage {
    Waiting,
    Looking,
    Finding,
    Smoothing,
    Coloring,
    Adding,
}

#[derive(Clone, Debug, PartialEq)]
pub enum MakingNews {
    Waiting { behind: String },
    Stage { stage: MakingStage, left: Option<Duration> },
    Shape(Vec<u8>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Advice {
    pub is_installed: bool,
    pub is_fine: bool,
    pub time: Duration,
}

pub trait Generator: Send + Sync {
    fn advice(&self) -> Result<Advice, Refusal> {
        Err(Refusal::NotAvailable(Feature::Making))
    }

    fn is_available(&self) -> bool {
        true
    }

    fn ready(&self) -> Result<Duration, Refusal>;
    fn make(&self, picture: &[u8], control: &Control, told: &mut dyn FnMut(MakingNews)) -> Result<Vec<u8>, Refusal>;
}

struct Missing;

impl Generator for Missing {
    fn is_available(&self) -> bool {
        false
    }

    fn ready(&self) -> Result<Duration, Refusal> {
        Err(Refusal::NotAvailable(Feature::Making))
    }

    fn make(&self, _: &[u8], _: &Control, _: &mut dyn FnMut(MakingNews)) -> Result<Vec<u8>, Refusal> {
        Err(Refusal::NotAvailable(Feature::Making))
    }
}

impl Pictures for Missing {
    fn is_available(&self) -> bool {
        false
    }

    fn draw(&self, _: &PictureRequest, _: &Control) -> Result<View, Refusal> {
        Err(Refusal::NotAvailable(Feature::Pictures))
    }
}

impl Slicing for Missing {
    fn is_available(&self) -> bool {
        false
    }

    fn slice(&self, _: &SliceRequest, _: &Control) -> Result<SliceResult, Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }

    fn export(&self, _: &SliceRequest, _: &std::path::Path, _: &Control) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Slicing))
    }
}

impl Printing for Missing {
    fn is_available(&self) -> bool {
        false
    }

    fn open_window(&self, _: &PrintRequest) -> Result<(), Refusal> {
        Err(Refusal::NotAvailable(Feature::Printing))
    }
}

#[derive(Clone)]
pub struct Outside {
    pub pictures: Arc<dyn Pictures>,
    pub slicing: Arc<dyn Slicing>,
    pub printing: Arc<dyn Printing>,
    pub generator: Arc<dyn Generator>,
}

impl Default for Outside {
    fn default() -> Self {
        Self {
            pictures: Arc::new(Missing),
            slicing: Arc::new(Missing),
            printing: Arc::new(Missing),
            generator: Arc::new(Missing),
        }
    }
}
