use std::io;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

use serde::{Deserialize, Serialize};
use slicer_model::{Machine, MachineId, USUAL_NOZZLE};
use slicer_profiles::{Choice, KNOWN, Known, machine_of};

use crate::workspace::default_machines;

const FILE: &str = "printers.json";
const MOST: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Mine {
    BuiltIn { id: String },
    Chosen {
        model: String,
        places: usize,
        #[serde(default = "usual_nozzle", skip_serializing_if = "is_usual")]
        nozzle: String,
    },
}

fn usual_nozzle() -> String {
    USUAL_NOZZLE.to_owned()
}

fn is_usual(nozzle: &str) -> bool {
    nozzle == USUAL_NOZZLE
}

static MINE: RwLock<Vec<Mine>> = RwLock::new(Vec::new());

impl Mine {
    pub fn id(&self) -> MachineId {
        match self {
            Self::BuiltIn { id } => MachineId(id.clone()),
            Self::Chosen { .. } => self.choice().map_or_else(|| MachineId(String::new()), |choice| choice.id()),
        }
    }

    pub fn choice(&self) -> Option<Choice> {
        match self {
            Self::BuiltIn { .. } => None,
            Self::Chosen { model, places, nozzle } => Some(Choice { model: model.clone(), places: *places, nozzle: nozzle.clone() }),
        }
    }

    pub fn of(id: &MachineId) -> Option<Self> {
        if default_machines().iter().any(|machine| machine.id == *id) {
            return Some(Self::BuiltIn { id: id.0.clone() });
        }
        KNOWN.iter().flat_map(Known::choices).find(|choice| choice.id() == *id).map(Self::from)
    }

    fn machine(&self) -> Option<Machine> {
        match self {
            Self::BuiltIn { id } => default_machines().into_iter().find(|machine| machine.id.0 == *id),
            Self::Chosen { places, .. } => {
                let choice = self.choice()?;
                let known = Known::named(&choice.model).filter(|known| known.nozzles.contains(&&*choice.nozzle))?;
                (1..=16).contains(places).then(|| machine_of(&choice, known.bed))
            }
        }
    }
}

impl From<Choice> for Mine {
    fn from(choice: Choice) -> Self {
        let id = choice.id();
        if default_machines().iter().any(|machine| machine.id == id) {
            return Self::BuiltIn { id: id.0 };
        }
        let Choice { model, places, nozzle } = choice;
        Self::Chosen { model, places, nozzle }
    }
}

fn usual() -> Vec<Mine> {
    default_machines().into_iter().map(|machine| Mine::BuiltIn { id: machine.id.0 }).collect()
}

pub fn mine() -> Vec<Mine> {
    let known = MINE.read().unwrap_or_else(PoisonError::into_inner);
    if known.is_empty() { usual() } else { known.clone() }
}

pub fn has_chosen() -> bool {
    !MINE.read().unwrap_or_else(PoisonError::into_inner).is_empty()
}

pub fn my_machines() -> Vec<Machine> {
    mine().iter().filter_map(Mine::machine).collect()
}

pub fn set_mine(wanted: Vec<Mine>) {
    let mut kept: Vec<Mine> = Vec::new();
    for own in wanted.into_iter().filter(|own| own.machine().is_some()).take(MOST) {
        if !kept.contains(&own) {
            kept.push(own);
        }
    }
    *MINE.write().unwrap_or_else(PoisonError::into_inner) = kept;
}

fn standard_path() -> Option<PathBuf> {
    crate::Prices::standard_path().map(|prices| prices.with_file_name(FILE))
}

pub fn load_mine() -> bool {
    let text = standard_path().and_then(|path| std::fs::read_to_string(path).ok());
    let known = text.and_then(|text| serde_json::from_str::<Vec<Mine>>(&text).ok());
    let is_known = known.is_some();
    set_mine(known.unwrap_or_default());
    is_known
}

pub fn save_mine() -> io::Result<()> {
    save_to(&standard_path().ok_or_else(|| io::Error::other("no home folder"))?)
}

fn save_to(path: &Path) -> io::Result<()> {
    if let Some(folder) = path.parent() {
        std::fs::create_dir_all(folder)?;
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, serde_json::to_vec_pretty(&mine())?)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chosen_printer_is_a_machine_even_without_its_program() {
        let chosen = Mine::Chosen { model: "Bambu Lab A1".into(), places: 4, nozzle: "0.4".into() };
        let machine = chosen.machine().expect("known");
        assert_eq!((machine.id.0.as_str(), machine.bed, machine.places.len()), ("bambu_lab_a1_4", [256; 3], 4));
        assert_eq!(Mine::of(&machine.id), Some(chosen));
        assert_eq!(Mine::of(&MachineId("kobra_x".into())), Some(Mine::BuiltIn { id: "kobra_x".into() }));
        assert_eq!(Mine::of(&MachineId("other".into())), None);
        assert!(Mine::Chosen { model: "No Such".into(), places: 1, nozzle: "0.4".into() }.machine().is_none());
    }

    #[test]
    fn the_saved_list_reads_back() {
        let list = vec![Mine::BuiltIn { id: "a1_mini".into() }, Mine::Chosen { model: "Bambu Lab P1S".into(), places: 1, nozzle: "0.4".into() }];
        let text = serde_json::to_string(&list).expect("written");
        assert_eq!(text, r#"[{"id":"a1_mini"},{"model":"Bambu Lab P1S","places":1}]"#);
        assert_eq!(serde_json::from_str::<Vec<Mine>>(&text).expect("read"), list);
    }
}
