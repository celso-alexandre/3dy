use std::borrow::Cow;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use slicer_model::{Machine, MachineId, Profile, ProfileId, ProfileKind, SettingValue, Settings};

use crate::shape::shaped_like;
use crate::number;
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
}

pub struct Known {
    pub model: &'static str,
    pub bed: [u32; 3],
}

pub const KNOWN: [Known; 7] = [
    Known { model: "Bambu Lab A1", bed: [256, 256, 256] },
    Known { model: "Bambu Lab A1 mini", bed: [180, 180, 180] },
    Known { model: "Bambu Lab P1P", bed: [256, 256, 250] },
    Known { model: "Bambu Lab P1S", bed: [256, 256, 250] },
    Known { model: "Bambu Lab X1", bed: [256, 256, 250] },
    Known { model: "Bambu Lab X1 Carbon", bed: [256, 256, 250] },
    Known { model: "Bambu Lab X1E", bed: [256, 256, 250] },
];

pub fn machine_of(choice: &Choice, bed: [u32; 3]) -> Machine {
    let short = choice.model.strip_prefix("Bambu Lab ").unwrap_or(&choice.model);
    let (name, places) = if choice.places > 1 {
        let places = (1..=choice.places).map(|number| fill("machine.ams_place", &[("number", &number.to_string())])).collect();
        (fill("machine.with_ams", &[("printer", short)]), places)
    } else {
        (short.to_owned(), vec![text("machine.single_place").to_owned()])
    };
    Machine { id: choice.id(), name, printer_model: choice.model.clone(), places, bed }
}

impl Choice {
    pub fn id(&self) -> MachineId {
        let name: String = self.model.to_lowercase().chars().map(|letter| if letter.is_ascii_alphanumeric() { letter } else { '_' }).collect();
        MachineId(format!("{name}_{}", self.places))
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
        let numbered = |key: &str, numbers: std::ops::RangeInclusive<u8>| -> Vec<String> {
            numbers.map(|number| fill(key, &[("number", &number.to_string())])).collect()
        };
        let target = |id: &str, name: &str, places: Vec<String>, surface, printer: &Arc<Printer>| {
            let machine = Machine {
                id: MachineId(id.to_owned()),
                name: text(name).to_owned(),
                printer_model: printer.model().to_owned(),
                places,
                bed: bed(&printer.installed.profile.values)
                    .ok_or_else(|| CatalogError::MissingPreset(printer.installed.profile.name.clone()))?,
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

    pub fn add(&mut self, bambu: &Vendor, choice: &Choice) -> Result<(), CatalogError> {
        if self.target(&choice.id()).is_some() {
            return Ok(());
        }
        let known = self.targets.iter().find(|target| target.machine.printer_model == choice.model).map(|target| Arc::clone(&target.printer));
        let printer = known.map_or_else(|| build(bambu, &self::bambu(bambu, &choice.model)?).map(Arc::new), Ok)?;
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
        let bambu = BAMBU_STUDIO.folder().map(|folder| BAMBU_STUDIO.open(&folder));
        let mut refused = Vec::new();
        for choice in choices {
            let added = match &bambu {
                Some(Ok(bambu)) => self.add(bambu, choice),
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

const MINI_MARK: &str = "@BBL A1M";

fn bambu(vendor: &Vendor, model: &str) -> Result<Recipe, CatalogError> {
    let printer = format!("{model} 0.4 nozzle");
    let missing = || CatalogError::MissingPreset(printer.clone());
    let values = vendor.resolve(ProfileKind::Printer, &printer).ok_or_else(missing)?;
    let normal = value(&values, "default_print_profile").ok_or_else(missing)?.to_owned();
    let marker = normal.find('@').map(|start| normal[start..].to_owned()).ok_or_else(missing)?;
    let here = |name: &str| Cow::Owned(name.replace(MINI_MARK, &marker));
    let plain = format!("Generic PLA {marker}");
    let normal_filament = if vendor.preset(ProfileKind::Filament, &plain).is_some() { plain } else { "Generic PLA".to_owned() };
    Ok(Recipe {
        normal_process: normal.into(),
        normal_filament: normal_filament.into(),
        steps: MINI.steps.map(|name| here(&name)),
        printer: printer.into(),
        marker: "".into(),
        ..MINI
    })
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
}

impl Builder<'_> {
    fn preset(&self, kind: ProfileKind, name: &str, own_copy: Option<&str>) -> Result<Installed, CatalogError> {
        let absent = || CatalogError::MissingPreset(name.to_owned());
        let mut values = as_saved(self.vendor.resolve(kind, name).ok_or_else(absent)?);
        values.retain(|key, _| !vendor::is_bookkeeping(key));
        for (key, value) in application_values(self.family, kind_name(kind))? {
            values.entry(key).or_insert(value);
        }
        for (key, value) in &self.saved_as {
            if let Some(known) = values.get_mut(key) {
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

pub(crate) fn as_saved(mut values: Settings) -> Settings {
    const HARDENED: &str = "_HS";
    let hardened: Vec<(String, SettingValue)> = values
        .iter()
        .filter_map(|(key, value)| Some((key.strip_suffix(HARDENED)?.to_owned(), value.clone())))
        .collect();
    values.extend(hardened);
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
    let builder = Builder { vendor, family: recipe.values, saved_as };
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
        let general = build(&vendor, &bambu(&vendor, "Bambu Lab A1 mini").expect("a recipe")).expect("built");
        assert_eq!(written.installed, general.installed);
        assert_eq!((written.normal_process(), written.normal_filament()), (general.normal_process(), general.normal_filament()));
        assert_eq!((written.steps, written.house_rules, written.model_code), (general.steps, general.house_rules, general.model_code));
        let names = |among: &[Installed]| among.iter().map(|installed| installed.profile.name.clone()).collect::<Vec<_>>();
        assert_eq!(names(&written.processes), names(&general.processes));
        let (few, all) = (names(&written.filaments), names(&general.filaments));
        assert!(few.iter().all(|name| all.contains(name)), "{few:?}");
    }

    #[test]
    fn every_bambu_with_one_nozzle_can_be_chosen() {
        let Some(vendor) = installed() else { return };
        let mut catalog = Catalog { targets: Vec::new() };
        let (mut added, mut refused) = (Vec::new(), Vec::new());
        for model in vendor.models() {
            for places in [1, 4] {
                match catalog.add(&vendor, &Choice { model: model.to_owned(), places }) {
                    Ok(()) => added.push(catalog.targets.last().expect("added").machine.clone()),
                    Err(error) => refused.push(format!("{model}: {error}")),
                }
            }
        }
        for target in &catalog.targets {
            assert!(target.machine.bed.iter().all(|side| (100..=600).contains(side)), "{:?}", target.machine);
            assert!(target.printer.model_code.is_some() && target.printer.steps.iter().all(|step| !step.is_empty()), "{}", target.machine.name);
        }
        for known in &KNOWN {
            let found = added.iter().find(|machine| machine.printer_model == known.model).unwrap_or_else(|| panic!("{}: {refused:?}", known.model));
            assert_eq!(found.bed, known.bed, "{}", known.model);
        }
        let ids: std::collections::BTreeSet<&MachineId> = added.iter().map(|machine| &machine.id).collect();
        assert_eq!(ids.len(), added.len());
        assert!(added.iter().any(|machine| machine.id.0 == "bambu_lab_a1_4" && machine.bed == [256; 3]), "{refused:?}");
    }
}
