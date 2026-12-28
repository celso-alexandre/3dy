use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use slicer_model::{Machine, MachineId, Profile, ProfileId, ProfileKind, SettingValue, Settings, USUAL_NOZZLE};

use crate::shape::shaped_like;
use crate::number;
use crate::retarget::first;
use crate::steps;
use crate::text::{fill, text};
use crate::vendor::{self, Vendor, VendorError};

pub const KOBRA_X: &str = "kobra_x";
pub const KOBRA_X_ACE: &str = "kobra_x7";
pub const A1_MINI: &str = "a1_mini";

pub const TEXTURED_PLATE: &str = "Textured PEI Plate";
pub const SMOOTH_PLATE: &str = "High Temp Plate";

const APPLICATION_VALUES: &str = include_str!("app_values.json");
const SPECIAL_MATERIAL: &str = "((";

#[derive(Debug)]
pub enum CatalogError {
    NotInstalled,
    Vendor(VendorError),
    MissingPreset(String),
    BadTable(&'static str),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotInstalled => formatter.write_str("neither Anycubic Slicer Next nor Bambu Studio is installed"),
            Self::Vendor(error) => error.fmt(formatter),
            Self::MissingPreset(name) => write!(formatter, "the official application has no usable preset {name:?}"),
            Self::BadTable(name) => write!(formatter, "built-in table {name} is damaged"),
        }
    }
}

impl std::error::Error for CatalogError {}

impl From<VendorError> for CatalogError {
    fn from(error: VendorError) -> Self {
        Self::Vendor(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Installed {
    pub id: ProfileId,
    pub profile: Profile,
}

#[derive(Clone, Debug)]
pub struct Printer {
    pub installed: Installed,
    pub processes: Vec<Installed>,
    pub filaments: Vec<Installed>,
    pub house_rules: Settings,
    pub model_code: Option<String>,
    normal_process: usize,
    normal_filament: usize,
    pub(crate) shares_filament_names: bool,
    pub(crate) keeps_other_choices: bool,
    pub(crate) materials: &'static [(&'static str, &'static str)],
    pub(crate) steps: [Settings; steps::COUNT],
}

impl Printer {
    pub fn normal_process(&self) -> &Installed {
        &self.processes[self.normal_process]
    }

    pub fn normal_filament(&self) -> &Installed {
        &self.filaments[self.normal_filament]
    }

    pub fn profiles(&self) -> impl Iterator<Item = &Installed> {
        std::iter::once(&self.installed).chain(&self.processes).chain(&self.filaments)
    }

    pub(crate) fn is_general(installed: &Installed) -> bool {
        !installed.profile.name.contains(SPECIAL_MATERIAL)
    }

    pub fn model(&self) -> &str {
        value(&self.installed.profile.values, "printer_model").unwrap_or_default()
    }

    pub fn adjusted_keys(&self, _: &ProfileId) -> Vec<&str> {
        Vec::new()
    }

    pub fn owns(&self, id: &ProfileId) -> bool {
        self.profiles().any(|installed| installed.id == *id)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Surface {
    Smooth,
    Textured,
}

#[derive(Clone, Debug)]
pub struct Target {
    pub machine: Machine,
    pub plate_type: &'static str,
    pub surface: Surface,
    pub printer: Arc<Printer>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Choice {
    pub model: String,
    pub places: usize,
    pub nozzle: String,
}

pub struct Known {
    pub model: &'static str,
    pub bed: [u32; 3],
    pub places: [usize; 2],
    pub nozzles: &'static [&'static str],
}

pub const KNOWN: [Known; 15] = [
    Known { model: "Anycubic Kobra X", bed: [260, 260, 260], places: [4, 7], nozzles: &["0.25", "0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra 4", bed: [260, 260, 260], places: [1, 4], nozzles: &["0.25", "0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra 3", bed: [255, 255, 260], places: [1, 4], nozzles: &["0.4"] },
    Known { model: "Anycubic Kobra 3 V2", bed: [255, 255, 260], places: [1, 4], nozzles: &["0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra 3 Max", bed: [426, 420, 501], places: [1, 4], nozzles: &["0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra 3 Max V2", bed: [426, 420, 501], places: [1, 4], nozzles: &["0.25", "0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra S1", bed: [250, 250, 250], places: [1, 4], nozzles: &["0.25", "0.4", "0.6", "0.8"] },
    Known { model: "Anycubic Kobra S1 Max", bed: [350, 350, 350], places: [1, 4], nozzles: &["0.25", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab A1", bed: [256, 256, 256], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab A1 mini", bed: [180, 180, 180], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab P1P", bed: [256, 256, 250], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab P1S", bed: [256, 256, 250], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab X1", bed: [256, 256, 250], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab X1 Carbon", bed: [256, 256, 250], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
    Known { model: "Bambu Lab X1E", bed: [256, 256, 250], places: [1, 4], nozzles: &["0.2", "0.4", "0.6", "0.8"] },
];

impl Known {
    pub fn named(model: &str) -> Option<&'static Self> {
        KNOWN.iter().find(|known| known.model.eq_ignore_ascii_case(model))
    }

    pub fn choice(&self, places: usize, nozzle: &str) -> Choice {
        Choice { model: self.model.to_owned(), places, nozzle: nozzle.to_owned() }
    }

    pub fn choices(&self) -> impl Iterator<Item = Choice> {
        self.nozzles.iter().flat_map(|nozzle| self.places.map(|places| self.choice(places, nozzle)))
    }
}

const KOBRA_X_MODEL: &str = "Anycubic Kobra X";

fn numbered(key: &str, numbers: std::ops::RangeInclusive<usize>) -> Vec<String> {
    numbers.map(|number| fill(key, &[("number", &number.to_string())])).collect()
}

pub fn machine_of(choice: &Choice, bed: [u32; 3]) -> Machine {
    let is_anycubic = choice.model.starts_with(ANYCUBIC);
    let short = choice.model.trim_start_matches("Bambu Lab ").trim_start_matches(ANYCUBIC).trim();
    let with = |key: &str| fill(key, &[("printer", short)]);
    let (name, places) = match (choice.model == KOBRA_X_MODEL, choice.places) {
        (true, 7) => (with("machine.with_ace"), [numbered("machine.kobra_place", 1..=3), numbered("machine.ace_place", 1..=4)].concat()),
        (true, places) => (short.to_owned(), numbered("machine.kobra_place", 1..=places)),
        (false, 1) => (short.to_owned(), vec![text("machine.single_place").to_owned()]),
        (false, places) if is_anycubic => (with("machine.with_ace"), numbered("machine.ace_place", 1..=places)),
        (false, places) => (with("machine.with_ams"), numbered("machine.ams_place", 1..=places)),
    };
    let is_usual = choice.nozzle == USUAL_NOZZLE;
    let name = if is_usual { name } else { format!("{name}, {} mm", slicer_language::decimal(&choice.nozzle)) };
    Machine { id: choice.id(), name, printer_model: choice.model.clone(), places, bed, nozzle: choice.nozzle.clone() }
}

impl Choice {
    pub fn id(&self) -> MachineId {
        let plain = |text: &str| -> String { text.to_lowercase().chars().map(|letter| if letter.is_ascii_alphanumeric() { letter } else { '_' }).collect() };
        let name = match (self.model == KOBRA_X_MODEL, self.places) {
            (true, 4) => KOBRA_X.to_owned(),
            (true, 7) => KOBRA_X_ACE.to_owned(),
            _ => format!("{}_{}", plain(&self.model), self.places),
        };
        let is_usual = self.nozzle == USUAL_NOZZLE;
        MachineId(if is_usual { name } else { format!("{name}_n{}", self.nozzle.replace('.', "")) })
    }
}

#[derive(Clone, Debug)]
pub struct Catalog {
    pub targets: Vec<Target>,
}

impl Catalog {
    pub fn installed() -> Result<Self, CatalogError> {
        let open = |application: &Application| application.folder().map(|folder| application.open(&folder)).transpose();
        let (anycubic, bambu) = (open(&ANYCUBIC_SLICER)?, open(&BAMBU_STUDIO)?);
        if anycubic.is_none() && bambu.is_none() {
            return Err(CatalogError::NotInstalled);
        }
        Self::from_vendors(anycubic.as_ref(), bambu.as_ref())
    }

    pub fn from_vendors(anycubic: Option<&Vendor>, bambu: Option<&Vendor>) -> Result<Self, CatalogError> {
        let target = |id: &str, name: &str, places: Vec<String>, surface, printer: &Arc<Printer>| {
            let machine = Machine {
                id: MachineId(id.to_owned()),
                name: text(name).to_owned(),
                printer_model: printer.model().to_owned(),
                places,
                bed: bed(&printer.installed.profile.values)
                    .ok_or_else(|| CatalogError::MissingPreset(printer.installed.profile.name.clone()))?,
                nozzle: USUAL_NOZZLE.to_owned(),
            };
            Ok::<_, CatalogError>(Target { machine, plate_type: TEXTURED_PLATE, surface, printer: printer.clone() })
        };
        let mut targets = Vec::new();
        if let Some(anycubic) = anycubic {
            let kobra = Arc::new(build(anycubic, &KOBRA)?);
            let feeders = [numbered("machine.kobra_place", 1..=3), numbered("machine.ace_place", 1..=4)].concat();
            let four = numbered("machine.kobra_place", 1..=4);
            targets.push(target(KOBRA_X, "machine.kobra_x", four, Surface::Smooth, &kobra)?);
            targets.push(target(KOBRA_X_ACE, "machine.kobra_x_ace", feeders, Surface::Textured, &kobra)?);
        }
        if let Some(bambu) = bambu {
            let mini = Arc::new(build(bambu, &MINI)?);
            let single = vec![text("machine.single_place").to_owned()];
            targets.push(target(A1_MINI, "machine.a1_mini", single, Surface::Textured, &mini)?);
        }
        Ok(Self { targets })
    }

    pub fn add(&mut self, vendor: &Vendor, choice: &Choice) -> Result<(), CatalogError> {
        if self.target(&choice.id()).is_some() {
            return Ok(());
        }
        let known = self.targets.iter().find(|target| target.machine.printer_model == choice.model && target.machine.nozzle == choice.nozzle).map(|target| Arc::clone(&target.printer));
        let printer = known.map_or_else(|| build(vendor, &general(vendor, &choice.model, &choice.nozzle)?).map(Arc::new), Ok)?;
        let values = &printer.installed.profile.values;
        let missing = || CatalogError::MissingPreset(printer.installed.profile.name.clone());
        if matches!(values.get("nozzle_diameter"), Some(SettingValue::Many(nozzles)) if nozzles.len() > 1) {
            return Err(missing());
        }
        let machine = machine_of(choice, bed(values).ok_or_else(missing)?);
        self.targets.push(Target { machine, plate_type: TEXTURED_PLATE, surface: Surface::Textured, printer });
        Ok(())
    }

    pub fn add_installed(&mut self, choices: &[Choice]) -> Vec<(Choice, CatalogError)> {
        let open = |application: &Application| application.folder().map(|folder| application.open(&folder));
        let is_anycubic = |choice: &Choice| choice.model.starts_with(ANYCUBIC);
        let anycubic = choices.iter().any(is_anycubic).then(|| open(&ANYCUBIC_SLICER)).flatten();
        let bambu = choices.iter().any(|choice| !is_anycubic(choice)).then(|| open(&BAMBU_STUDIO)).flatten();
        let mut refused = Vec::new();
        for choice in choices {
            let added = match if is_anycubic(choice) { &anycubic } else { &bambu } {
                Some(Ok(vendor)) => self.add(vendor, choice),
                Some(Err(error)) => Err(CatalogError::MissingPreset(format!("{}: {error}", choice.model))),
                None => Err(CatalogError::NotInstalled),
            };
            refused.extend(added.err().map(|error| (choice.clone(), error)));
        }
        refused
    }

    pub fn target(&self, machine: &MachineId) -> Option<&Target> {
        self.targets.iter().find(|target| target.machine.id == *machine)
    }

    pub fn machines(&self) -> Vec<Machine> {
        self.targets.iter().map(|target| target.machine.clone()).collect()
    }
}

pub(crate) struct Application {
    pub(crate) name: &'static str,
    pub(crate) vendor: &'static str,
    installed: &'static str,
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    updated: &'static str,
}

pub(crate) const ANYCUBIC_SLICER: Application = Application {
    name: "AnycubicSlicerNext",
    vendor: "Anycubic",
    installed: "app/com.anycubic.AnycubicSlicer/current/active/files/resources/profiles",
    updated: ".var/app/com.anycubic.AnycubicSlicer/config/AnycubicSlicerNext/system",
};

pub(crate) const BAMBU_STUDIO: Application = Application {
    name: "BambuStudio",
    vendor: "BBL",
    installed: "app/com.bambulab.BambuStudio/current/active/files/share/BambuStudio/profiles",
    updated: ".var/app/com.bambulab.BambuStudio/config/BambuStudio/system",
};

impl Application {
    #[cfg(target_os = "linux")]
    pub(crate) fn folder(&self) -> Option<PathBuf> {
        let home = std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share/flatpak"));
        let roots = home.into_iter().chain([PathBuf::from("/var/lib/flatpak")]);
        roots.map(|root| root.join(self.installed)).find(|folder| folder.is_dir())
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn updated_folder(&self) -> Option<PathBuf> {
        let folder = PathBuf::from(std::env::var_os("HOME")?).join(self.updated);
        folder.is_dir().then_some(folder)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn folder(&self) -> Option<PathBuf> {
        slicer_guard::official(self.installed.split('/').nth(1)?).map(|official| official.profiles)
    }

    #[cfg(not(target_os = "linux"))]
    pub(crate) fn updated_folder(&self) -> Option<PathBuf> {
        slicer_guard::official(self.installed.split('/').nth(1)?)?.updated_profiles
    }

    fn settings_folder(&self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        let updated = Some(PathBuf::from(std::env::var_os("HOME")?).join(self.updated));
        #[cfg(not(target_os = "linux"))]
        let updated = self.updated_folder();
        updated?.parent().map(Path::to_path_buf).filter(|folder| folder.is_dir())
    }

    pub(crate) fn open(&self, folder: &Path) -> Result<Vendor, VendorError> {
        Vendor::from_folder(folder, self.vendor, self.name)
    }
}

pub fn settings_folders() -> Vec<PathBuf> {
    [&ANYCUBIC_SLICER, &BAMBU_STUDIO].into_iter().filter_map(Application::settings_folder).collect()
}

pub fn installed_programs() -> [bool; 2] {
    [&ANYCUBIC_SLICER, &BAMBU_STUDIO].map(|program| program.folder().is_some())
}

pub fn updated_folders() -> Vec<PathBuf> {
    [&ANYCUBIC_SLICER, &BAMBU_STUDIO].into_iter().filter_map(Application::updated_folder).collect()
}

pub(crate) fn value<'a>(values: &'a Settings, key: &str) -> Option<&'a str> {
    match values.get(key)? {
        SettingValue::One(text) => Some(text),
        SettingValue::Many(texts) => texts.first().map(String::as_str),
    }
}

fn bed(values: &Settings) -> Option<[u32; 3]> {
    let SettingValue::Many(corners) = values.get("printable_area")? else { return None };
    let mut size = [0.0_f64; 2];
    for corner in corners {
        let (across, along) = corner.split_once('x')?;
        size = [size[0].max(number::parse(across)?), size[1].max(number::parse(along)?)];
    }
    let height = number::parse(value(values, "printable_height")?)?;
    Some([size[0] as u32, size[1] as u32, height as u32])
}

type Name = Cow<'static, str>;

#[derive(Clone)]
struct Recipe {
    printer: Name,
    own_copy: Option<&'static str>,
    marker: Name,
    normal_process: Name,
    normal_filament: Name,
    materials: &'static [(&'static str, &'static str)],
    values: &'static str,
    shares_filament_names: bool,
    keeps_other_choices: bool,
    house_rules: &'static [(&'static str, &'static str)],
    steps: [Name; steps::COUNT],
}

const KOBRA: Recipe = Recipe {
    printer: Cow::Borrowed("Anycubic Kobra X 0.4 nozzle"),
    own_copy: Some("Anycubic Kobra X 0.4 nozzle - C\u{f3}pia"),
    marker: Cow::Borrowed("@Anycubic Kobra X 0.4 nozzle"),
    normal_process: Cow::Borrowed("0.20mm Standard @Anycubic Kobra X 0.4 nozzle"),
    normal_filament: Cow::Borrowed("Anycubic PLA @Anycubic Kobra X 0.4 nozzle"),
    materials: &[
        ("petg-cf", "Anycubic PETG-CF"),
        ("petg cf", "Anycubic PETG-CF"),
        ("pla-cf", "Anycubic PLA-CF"),
        ("pla cf", "Anycubic PLA-CF"),
        ("petg", "Anycubic PETG"),
        ("abs", "Anycubic ABS"),
        ("asa", "Anycubic ASA"),
        ("tpu", "Anycubic TPU for ACE"),
        ("tpu", "Anycubic TPU"),
        ("pva", "Anycubic PVA"),
        ("matte", "Anycubic PLA Matte"),
        ("silk", "Anycubic PLA Silk"),
        ("glow", "Anycubic PLA Glow"),
        ("luminous", "Anycubic PLA Glow"),
        ("wood", "Anycubic PLA Wood"),
        ("translucent", "Anycubic PLA Translucent"),
        ("high speed", "Anycubic PLA High Speed"),
        ("pla+", "Anycubic PLA+"),
        ("pla plus", "Anycubic PLA+"),
    ],
    values: "kobra_x",
    shares_filament_names: false,
    keeps_other_choices: false,
    house_rules: &[
        ("brim_type", "no_brim"),
        ("enable_arc_fitting", "1"),
        ("resolution", "0.05"),
        ("tree_support_auto_brim", "0"),
        ("tree_support_brim_width", "0"),
    ],
    steps: [
        Cow::Borrowed("0.28mm Standard @Anycubic Kobra X 0.4 nozzle"),
        Cow::Borrowed("0.24mm Standard @Anycubic Kobra X 0.4 nozzle"),
        Cow::Borrowed("0.20mm Standard @Anycubic Kobra X 0.4 nozzle"),
        Cow::Borrowed("0.16mm Standard @Anycubic Kobra X 0.4 nozzle"),
        Cow::Borrowed("0.12mm High Quality @Anycubic Kobra X 0.4 nozzle"),
    ],
};

const MINI: Recipe = Recipe {
    printer: Cow::Borrowed("Bambu Lab A1 mini 0.4 nozzle"),
    own_copy: None,
    marker: Cow::Borrowed("@BBL A1M"),
    normal_process: Cow::Borrowed("0.20mm Standard @BBL A1M"),
    normal_filament: Cow::Borrowed("Generic PLA @BBL A1M"),
    materials: &[
        ("petg-cf", "Bambu PETG-CF"),
        ("petg cf", "Bambu PETG-CF"),
        ("pla-cf", "Generic PLA-CF"),
        ("pla cf", "Generic PLA-CF"),
        ("petg", "Generic PETG"),
        ("tpu", "Generic TPU"),
        ("pva", "Generic PVA"),
        ("matte", "Bambu PLA Matte"),
        ("silk", "Generic PLA Silk"),
        ("glow", "Bambu PLA Glow"),
        ("luminous", "Bambu PLA Glow"),
        ("wood", "Bambu PLA Wood"),
        ("translucent", "Bambu PLA Translucent"),
        ("high speed", "Generic PLA High Speed"),
    ],
    values: "a1_mini",
    shares_filament_names: true,
    keeps_other_choices: true,
    house_rules: &[("brim_type", "no_brim"), ("tree_support_auto_brim", "0"), ("tree_support_brim_width", "0")],
    steps: [
        Cow::Borrowed("0.28mm Extra Draft @BBL A1M"),
        Cow::Borrowed("0.24mm Draft @BBL A1M"),
        Cow::Borrowed("0.20mm Standard @BBL A1M"),
        Cow::Borrowed("0.16mm Optimal @BBL A1M"),
        Cow::Borrowed("0.12mm High Quality @BBL A1M"),
    ],
};

const ANYCUBIC: &str = "Anycubic ";
const LEAST_QUALITIES: usize = 3;

fn general(vendor: &Vendor, model: &str, nozzle: &str) -> Result<Recipe, CatalogError> {
    let written = if model.starts_with(ANYCUBIC) { &KOBRA } else { &MINI };
    let printer = format!("{model} {nozzle} nozzle");
    let missing = || CatalogError::MissingPreset(printer.clone());
    let values = vendor.resolve(ProfileKind::Printer, &printer).ok_or_else(missing)?;
    let normal = value(&values, "default_print_profile").ok_or_else(missing)?.to_owned();
    let marker = normal.find('@').map(|start| normal[start..].to_owned()).ok_or_else(missing)?;
    let is_anycubic = model.starts_with(ANYCUBIC);
    let own_marker = format!("@{printer}");
    let of_this = |name: &str| name.split_once('@').map_or_else(|| name.to_owned(), |(name, _)| format!("{name}{own_marker}"));
    let usual = value(&values, "default_filament_profile").filter(|_| is_anycubic).map(of_this);
    let (normal, marker) = if is_anycubic { (normal.replace(&marker, &own_marker), own_marker) } else { (normal, marker) };
    let recipe = Recipe {
        printer: printer.clone().into(),
        own_copy: None,
        marker: if is_anycubic { marker.clone().into() } else { "".into() },
        shares_filament_names: true,
        house_rules: MINI.house_rules,
        ..written.clone()
    };
    let filaments = presets_for(vendor, ProfileKind::Filament, &recipe);
    let plain = format!("Generic PLA {marker}");
    let has = |name: &&str| filaments.iter().any(|known| known == name);
    let normal_filament = usual.as_deref().filter(has).or_else(|| Some(&*plain).filter(has)).map(str::to_owned);
    let normal_filament = normal_filament.or_else(|| filaments.iter().find(|name| base_name(name) == "Generic PLA").cloned()).ok_or_else(missing)?;
    let processes = presets_for(vendor, ProfileKind::Process, &recipe);
    let steps = qualities(vendor, &processes, &normal).ok_or_else(missing)?;
    let written_mark = written.normal_process.find('@').map_or("", |start| &written.normal_process[start..]);
    let mut steps = steps.into_iter().zip(&written.steps).map(|(own, step)| {
        let same = step.replace(written_mark, &marker);
        if nozzle == USUAL_NOZZLE && processes.contains(&same) { same } else { own }
    });
    let steps = std::array::from_fn(|_| steps.next().unwrap_or_else(|| normal.clone()).into());
    Ok(Recipe { normal_process: normal.into(), normal_filament: normal_filament.into(), steps, ..recipe })
}

fn qualities(vendor: &Vendor, processes: &[String], normal: &str) -> Option<[String; steps::COUNT]> {
    let height = |name: &str| number::parse(value(&vendor.resolve(ProfileKind::Process, name)?, "layer_height")?);
    let is_special = |name: &str| ["High Quality", "Strength"].iter().any(|word| name.contains(word));
    let own = height(normal)?;
    let mut found: Vec<(f64, &str)> = vec![(own, normal)];
    let mut others: Vec<&String> = processes.iter().filter(|name| !name.contains(SPECIAL_MATERIAL)).collect();
    others.sort_by_key(|name| is_special(name));
    for name in others {
        let height = height(name)?;
        if found.iter().all(|(known, _)| (known - height).abs() > 0.001) {
            found.push((height, name));
        }
    }
    if found.len() < LEAST_QUALITIES {
        return None;
    }
    found.sort_by(|one, other| other.0.total_cmp(&one.0));
    let at = found.iter().position(|(_, name)| *name == normal)?;
    let place = |step: usize| (at + step).saturating_sub(steps::NORMAL).min(found.len() - 1);
    Some(std::array::from_fn(|step| found[place(step)].1.to_owned()))
}

fn application_values(family: &str, kind: &str) -> Result<Settings, CatalogError> {
    let damaged = CatalogError::BadTable("app_values");
    let Ok(values) = serde_json::from_str::<Value>(APPLICATION_VALUES) else { return Err(damaged) };
    let Some(values) = values.get(family).and_then(|family| family.get(kind)).and_then(Value::as_object) else {
        return Err(damaged);
    };
    values.iter().map(|(key, value)| Some((key.clone(), vendor::setting(value)?))).collect::<Option<_>>().ok_or(damaged)
}

pub(crate) fn default_value(family: &str, kind: &str, key: &str) -> Option<SettingValue> {
    application_values(family, kind).ok()?.remove(key)
}

struct Builder<'a> {
    vendor: &'a Vendor,
    family: &'static str,
    saved_as: Settings,
    keeps_monotonic: bool,
}

impl Builder<'_> {
    fn preset(&self, kind: ProfileKind, name: &str, own_copy: Option<&str>) -> Result<Installed, CatalogError> {
        let absent = || CatalogError::MissingPreset(name.to_owned());
        let mut values = saved(self.vendor, kind, name).ok_or_else(absent)?;
        values.retain(|key, _| !vendor::is_bookkeeping(key));
        if kind == ProfileKind::Filament {
            for_the_usual_nozzle(&mut values);
        }
        for (key, value) in application_values(self.family, kind_name(kind))? {
            values.entry(key).or_insert(value);
        }
        for (key, value) in &self.saved_as {
            if let Some(known) = values.get_mut(key).filter(|known| !self.keeps_monotonic || first(known) != "monotonic") {
                *known = shaped_like(Some(known), value.clone());
            }
        }
        if let Some(id) = self.vendor.filament_id(name).filter(|_| kind == ProfileKind::Filament) {
            values.insert("filament_ids".to_owned(), SettingValue::Many(vec![id]));
        }
        if own_copy.is_some() {
            values.insert("inherits".to_owned(), SettingValue::One(name.to_owned()));
        }
        let (id, profile) = slicer_project::freeze(Profile {
            kind,
            name: own_copy.unwrap_or(name).to_owned(),
            source: self.vendor.source.clone(),
            source_version: self.vendor.version.clone(),
            values,
        });
        Ok(Installed { id, profile })
    }
}

fn for_the_usual_nozzle(values: &mut Settings) {
    let Some(SettingValue::Many(nozzles)) = values.get("filament_extruder_variant") else { return };
    let count = nozzles.len();
    for value in values.values_mut() {
        if let SettingValue::Many(texts) = value
            && count > 1
            && texts.len() == count
        {
            texts.truncate(1);
        }
    }
}

pub(crate) fn saved(vendor: &Vendor, kind: ProfileKind, name: &str) -> Option<Settings> {
    let values = vendor.resolve(kind, name)?;
    let is_hardened = kind != ProfileKind::Filament || {
        let printer = value(&values, "compatible_printers").and_then(|printer| vendor.resolve(ProfileKind::Printer, printer));
        printer.is_none_or(|printer| value(&printer, "nozzle_type") != Some("brass"))
    };
    Some(for_the_nozzle(values, if is_hardened { "_HS" } else { "_BRASS" }))
}

fn for_the_nozzle(mut values: Settings, ending: &str) -> Settings {
    let is_set = |value: &SettingValue| first(value) != "0";
    let own: Vec<(String, SettingValue)> = values
        .iter()
        .filter(|(_, value)| is_set(value))
        .filter_map(|(key, value)| Some((key.strip_suffix(ending)?.to_owned(), value.clone())))
        .collect();
    values.extend(own);
    values
}

pub(crate) fn kind_name(kind: ProfileKind) -> &'static str {
    match kind {
        ProfileKind::Printer => "printer",
        ProfileKind::Process => "process",
        ProfileKind::Filament => "filament",
    }
}

const PLACES: [&str; 2] = ["best_object_pos", "default_wipe_tower_pos"];

fn as_place(text: &str) -> Option<String> {
    let (across, along) = text.split_once('x')?;
    Some(format!("{},{}", number::parse(across)?, number::parse(along)?))
}

fn build(vendor: &Vendor, recipe: &Recipe) -> Result<Printer, CatalogError> {
    let mut saved_as = application_values(recipe.values, "saved_as")?;
    let own = vendor.resolve(ProfileKind::Printer, &recipe.printer).unwrap_or_default();
    for key in PLACES {
        if let (Some(known), Some(place)) = (saved_as.get_mut(key), value(&own, key).and_then(as_place)) {
            *known = SettingValue::One(place);
        }
    }
    let builder = Builder { vendor, family: recipe.values, saved_as, keeps_monotonic: recipe.own_copy.is_none() };
    let all = |kind| -> Result<Vec<Installed>, CatalogError> {
        presets_for(vendor, kind, recipe).iter().map(|name| builder.preset(kind, name, None)).collect()
    };
    let (processes, filaments) = (all(ProfileKind::Process)?, all(ProfileKind::Filament)?);
    let find = |among: &[Installed], name: &str| {
        let found = among.iter().position(|installed| installed.profile.name == name);
        found.ok_or_else(|| CatalogError::MissingPreset(name.to_owned()))
    };
    let normal_process = find(&processes, &recipe.normal_process)?;
    let normal_filament = find(&filaments, &recipe.normal_filament)?;
    let normal = processes[normal_process].profile.values.clone();
    let mut steps: [Settings; steps::COUNT] = Default::default();
    for (step, name) in steps.iter_mut().zip(&recipe.steps) {
        *step = steps::values(&normal, &processes[find(&processes, name)?].profile.values);
    }
    let rules = recipe.house_rules.iter().map(|(key, value)| {
        let value = SettingValue::One((*value).to_owned());
        ((*key).to_owned(), shaped_like(normal.get(*key), value))
    });
    Ok(Printer {
        installed: builder.preset(ProfileKind::Printer, &recipe.printer, recipe.own_copy)?,
        house_rules: rules.collect(),
        model_code: value(&own, "printer_model").and_then(|model| vendor.model_code(model)),
        normal_process,
        normal_filament,
        shares_filament_names: recipe.shares_filament_names,
        keeps_other_choices: recipe.keeps_other_choices,
        materials: recipe.materials,
        steps: steps::complete(steps, &normal),
        processes,
        filaments,
    })
}

fn presets_for(vendor: &Vendor, kind: ProfileKind, recipe: &Recipe) -> Vec<String> {
    let printer: &str = &recipe.printer;
    let fits = |name: &&str| {
        name.contains(&*recipe.marker) && vendor.preset(kind, name).is_some_and(|preset| preset.is_visible)
            && vendor.resolve(kind, name).is_some_and(|values| match values.get("compatible_printers") {
                Some(SettingValue::Many(printers)) => printers.iter().any(|known| known == printer),
                Some(SettingValue::One(known)) => known == printer,
                None => false,
            })
    };
    vendor.names(kind).filter(fits).map(str::to_owned).collect()
}

pub(crate) fn base_name(name: &str) -> &str {
    let name = name.split_once('@').map_or(name, |(base, _)| base);
    let name = match name.rsplit_once('(') {
        Some((base, file)) if file.trim_end().trim_end_matches(')').ends_with(".3mf") => base,
        _ => name,
    };
    name.trim()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> Option<Vendor> {
        BAMBU_STUDIO.open(&BAMBU_STUDIO.folder()?).ok()
    }

    #[test]
    fn the_general_recipe_builds_the_a1_mini_exactly_as_the_written_one() {
        let Some(vendor) = installed() else { return };
        let written = build(&vendor, &MINI).expect("built");
        let general = build(&vendor, &general(&vendor, "Bambu Lab A1 mini", USUAL_NOZZLE).expect("a recipe")).expect("built");
        assert_eq!(written.installed, general.installed);
        assert_eq!((written.normal_process(), written.normal_filament()), (general.normal_process(), general.normal_filament()));
        assert_eq!((written.steps, written.house_rules, written.model_code), (general.steps, general.house_rules, general.model_code));
        let names = |among: &[Installed]| among.iter().map(|installed| installed.profile.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&written.processes), names(&general.processes));
        let (few, all) = (names(&written.filaments), names(&general.filaments));
        assert!(few.iter().all(|name| all.contains(name)), "{few:?}");
    }

    #[test]
    fn every_known_printer_can_be_chosen_with_every_nozzle() {
        let check = |known: &Known| {
            let application = if known.model.starts_with(ANYCUBIC) { &ANYCUBIC_SLICER } else { &BAMBU_STUDIO };
            let Some(vendor) = application.folder().and_then(|folder| application.open(&folder).ok()) else { return };
            let mut catalog = Catalog { targets: Vec::new() };
            for choice in known.choices() {
                let before = catalog.targets.len();
                catalog.add(&vendor, &choice).unwrap_or_else(|error| panic!("{choice:?}: {error}"));
                assert_eq!(catalog.targets.len(), before + 1, "{choice:?}");
                let target = &catalog.targets[before];
                assert_eq!((target.machine.bed, target.machine.places.len()), (known.bed, choice.places), "{choice:?}");
                let nozzles = target.printer.normal_filament().profile.values.get("filament_extruder_variant");
                assert!(!matches!(nozzles, Some(SettingValue::Many(nozzles)) if nozzles.len() > 1), "{choice:?}");
                assert_eq!(target.machine, machine_of(&choice, known.bed));
                assert_eq!(value(&target.printer.installed.profile.values, "nozzle_diameter"), Some(&*choice.nozzle));
                assert!(target.printer.model_code.is_some() && !target.printer.steps[0].is_empty(), "{choice:?}");
                let heights: Vec<f64> = target.printer.steps.iter().filter_map(|step| number::parse(value(step, "layer_height")?)).collect();
                assert!(heights.len() == steps::COUNT && heights.is_sorted_by(|one, next| one >= next) && heights[0] > heights[4], "{choice:?}: {heights:?}");
            }
        };
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..6 {
                scope.spawn(|| {
                    while let Some(known) = KNOWN.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                        check(known);
                    }
                });
            }
        });
    }

    #[test]
    fn a_general_kobra_x_differs_from_the_written_one_only_in_the_rules_of_the_shop() {
        let Some(vendor) = ANYCUBIC_SLICER.folder().and_then(|folder| ANYCUBIC_SLICER.open(&folder).ok()) else { return };
        let written = build(&vendor, &KOBRA).expect("built");
        let general = build(&vendor, &general(&vendor, KOBRA_X_MODEL, USUAL_NOZZLE).expect("a recipe")).expect("built");
        assert_eq!((written.normal_process(), written.normal_filament()), (general.normal_process(), general.normal_filament()));
        assert_eq!((written.steps, written.model_code), (general.steps, general.model_code));
        assert_eq!(written.filaments, general.filaments);
    }

    #[test]
    fn a_filament_uses_the_values_of_the_nozzle_of_the_printer() {
        let values = Settings::from([("heat", "205"), ("heat_BRASS", "210"), ("heat_HS", "220"), ("wait", "8"), ("wait_HS", "12"), ("fan", "80"), ("fan_HS", "0")].map(|(key, value)| (key.to_owned(), SettingValue::Many(vec![value.to_owned()]))));
        let read = |ending| {
            let values = for_the_nozzle(values.clone(), ending);
            ["heat", "wait", "fan"].map(|key| value(&values, key).expect("a value").to_owned())
        };
        assert_eq!(read("_BRASS"), ["210", "8", "80"]);
        assert_eq!(read("_HS"), ["220", "12", "80"]);
        let Some(vendor) = ANYCUBIC_SLICER.folder().and_then(|folder| ANYCUBIC_SLICER.open(&folder).ok()) else { return };
        let brass = saved(&vendor, ProfileKind::Filament, "Anycubic PLA @Anycubic Kobra S1 0.4 nozzle").expect("a preset");
        assert_eq!((value(&brass, "nozzle_temperature"), value(&brass, "slow_down_layer_time")), (Some("210"), Some("8")));
    }

    #[test]
    fn old_names_of_printers_stay() {
        let id = |model: &str, places, nozzle: &str| Known::named(model).expect("known").choice(places, nozzle).id().0;
        assert_eq!(id("Bambu Lab A1", 4, "0.4"), "bambu_lab_a1_4");
        assert_eq!((id("Anycubic Kobra X", 4, "0.4"), id("Anycubic Kobra X", 7, "0.4")), (KOBRA_X.to_owned(), KOBRA_X_ACE.to_owned()));
        assert_eq!((id("Anycubic Kobra X", 7, "0.25"), id("Anycubic Kobra S1", 1, "0.6")), ("kobra_x7_n025".to_owned(), "anycubic_kobra_s1_1_n06".to_owned()));
        let ids: std::collections::BTreeSet<MachineId> = KNOWN.iter().flat_map(Known::choices).map(|choice| choice.id()).collect();
        assert_eq!(ids.len(), KNOWN.iter().map(|known| known.nozzles.len() * 2).sum::<usize>());
    }
}
