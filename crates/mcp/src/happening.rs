use std::collections::BTreeSet;

use slicer_editor::{Command, Item, Outcome, Revision};
use slicer_model::{Document, ObjectId, PartId, PlacementId, PlateId, SlotIndex};

use crate::workspace::{WindowEvent, Workspace};

const MOST_PIECES: usize = 200;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Happening {
    pub tab: String,
    pub is_change: bool,
    pub label: String,
    pub revision: Revision,
    pub plate: Option<PlateId>,
    pub pieces: Vec<PlacementId>,
    pub parts: Vec<(ObjectId, PartId)>,
    pub spot: Option<Spot>,
    pub settings: Vec<String>,
    pub color: Option<SlotIndex>,
    pub layer: Option<u32>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub piece: PlacementId,
    pub point: [f64; 3],
    pub from: Option<[f64; 3]>,
}

fn keys(command: &Command) -> Vec<String> {
    match command {
        Command::ChangeSettings { set, reset, .. } | Command::ChangeOverrides { set, reset, .. } => {
            set.keys().chain(reset).cloned().collect()
        }
        Command::SetPlateType { .. } => vec!["curr_bed_type".to_owned()],
        _ => Vec::new(),
    }
}

fn is_placing(command: &Command) -> bool {
    !matches!(command, Command::ChangeSettings { .. } | Command::SetPlateType { .. } | Command::ChangeColor { .. } | Command::RenamePlate { .. } | Command::AcceptWarning { .. })
}

pub(crate) fn changed(document: &Document, outcome: &Outcome, commands: &[Command]) -> Happening {
    let settings: BTreeSet<String> = commands.iter().flat_map(keys).collect();
    let color = commands.iter().find_map(|command| if let Command::ChangeColor { slot, .. } = command { Some(*slot) } else { None });
    let mut objects: BTreeSet<&ObjectId> = BTreeSet::new();
    let mut parts = Vec::new();
    let mut touched: BTreeSet<&PlacementId> = BTreeSet::new();
    for item in &outcome.changed {
        match item {
            Item::Piece(piece) | Item::PieceColors(piece) => drop(touched.insert(piece)),
            Item::Object(object) => drop(objects.insert(object)),
            Item::Part(object, part) => {
                objects.insert(object);
                parts.push((object.clone(), part.clone()));
            }
            _ => {}
        }
    }
    let is_about_pieces = commands.is_empty() || commands.iter().any(is_placing);
    let all = document.plates.iter().flat_map(|plate| plate.placements.iter().map(move |placement| (&plate.id, placement)));
    let own = all.filter(|(_, placement)| is_about_pieces && (touched.contains(&placement.id) || objects.contains(&placement.object)));
    let own: Vec<(&PlateId, &PlacementId)> = own.map(|(plate, placement)| (plate, &placement.id)).take(MOST_PIECES).collect();
    let plate = own.first().map(|(plate, _)| (*plate).clone()).or_else(|| outcome.plates.first().cloned());
    Happening {
        is_change: true,
        revision: outcome.revision,
        pieces: own.iter().filter(|(own, _)| Some(*own) == plate.as_ref()).map(|(_, piece)| (*piece).clone()).collect(),
        plate,
        parts,
        settings: settings.into_iter().collect(),
        color,
        ..Happening::default()
    }
}

impl Workspace {
    pub(crate) fn tell_change(&mut self, position: usize, label: &str, outcome: &Outcome, commands: &[Command]) {
        if outcome.steps.is_empty() {
            return;
        }
        let tab = &self.tabs[position];
        let happening = changed(tab.editor.document(), outcome, commands);
        let happening = Happening { tab: tab.id.clone(), label: label.to_owned(), ..happening };
        self.tell(WindowEvent::Claude(happening));
    }

    pub(crate) fn tell_place(&mut self, position: usize, happening: Happening) {
        let tab = &self.tabs[position];
        let happening = Happening { tab: tab.id.clone(), revision: tab.editor.revision(), is_change: false, ..happening };
        self.tell(WindowEvent::Claude(happening));
    }

    pub(crate) fn mark_spot(&mut self, tab: &str, spot: Spot) {
        if let Some(WindowEvent::Claude(happening)) = self.events.back_mut().filter(|event| matches!(event, WindowEvent::Claude(own) if own.tab == tab)) {
            happening.pieces = vec![spot.piece.clone()];
            happening.spot = Some(spot);
        }
    }
}
