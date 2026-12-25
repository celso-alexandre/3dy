use std::collections::HashSet;

use slicer_editor::Revision;
use slicer_mcp::{SliceRequest, SliceResult};
use slicer_model::PlateId;

use crate::app::App;
use crate::check::duration;
use crate::price::Amount;
use crate::text::fill;
use crate::unit_price::money;

const MOST: usize = 60;

#[derive(Clone)]
struct Before {
    tab: String,
    plate: PlateId,
    machine: usize,
    words: String,
    at: Revision,
}

#[derive(Default)]
pub struct KnownResults {
    before: Vec<Before>,
    asked: HashSet<(String, PlateId, Revision)>,
    is_looking: bool,
}

pub struct Kept {
    new: Option<Before>,
    was: Revision,
}

impl App {
    pub fn result_to_keep(&mut self) -> Kept {
        let at = self.tabs[self.active].plate;
        let (tab, plate) = self.place();
        let was = self.editor().plate_revision(&plate);
        let (Some(cost), Some(machine)) = (self.cost_of(at), self.tabs[self.active].view().machine) else { return Kept { new: None, was } };
        let time = duration(cost.seconds);
        let each = self.price_each(at);
        let whole = match crate::price::totals(&[Some(cost)]).cost {
            Amount::Known(cents) => Some(money(cents)),
            _ => None,
        };
        let words = match (each, whole) {
            (Some(each), _) => fill("price.on_other", &[("time", &time), ("price", &money(each))]),
            (None, Some(whole)) => fill("price.on_other_plate", &[("time", &time), ("price", &whole)]),
            _ => time,
        };
        Kept { new: Some(Before { tab, plate, machine, words, at: was }), was }
    }

    pub fn keep_result(&mut self, kept: Kept) {
        let (tab, plate) = self.place();
        let now = self.editor().plate_revision(&plate);
        let is_here = |before: &Before| before.tab == tab && before.plate == plate;
        self.known.before.retain(|before| !is_here(before) || before.at == kept.was);
        self.known.before.iter_mut().filter(|before| is_here(before)).for_each(|before| before.at = now);
        if let Some(new) = kept.new {
            self.known.before.retain(|before| !is_here(before) || before.machine != new.machine);
            self.known.before.push(Before { at: now, ..new });
        }
        let extra = self.known.before.len().saturating_sub(MOST);
        self.known.before.drain(..extra);
    }

    pub fn known_on(&self, machine: usize) -> Option<&str> {
        let (tab, plate) = self.place();
        let now = self.editor().plate_revision(&plate);
        let before = self.known.before.iter().find(|before| before.machine == machine && before.at == now && before.tab == tab && before.plate == plate)?;
        Some(&before.words)
    }

    pub fn look_for_known_slices(&mut self) {
        if self.known.is_looking || self.tabs.is_empty() || self.is_preparing() || self.live_is_running() {
            return;
        }
        let tab = &self.tabs[self.active];
        let file = self.file_at(self.active);
        let waiting = tab.plates.iter().enumerate().find_map(|(at, view)| {
            let key = (tab.id.clone(), view.id.clone(), file.editor.plate_revision(&view.id));
            let is_wanted = view.machine.is_some() && !view.pieces.is_empty() && self.result_of(at).is_none() && !self.known.asked.contains(&key);
            is_wanted.then_some(key)
        });
        let Some((id, plate, revision)) = waiting else { return };
        if file.is_unsaved() {
            return;
        }
        let machine = file.editor.document().plates.iter().find(|own| own.id == plate).and_then(|own| own.machine.clone());
        let request = SliceRequest { document: file.editor.document().clone(), source: file.source(), plate: plate.clone(), machine };
        self.known.asked.insert((id.clone(), plate.clone(), revision));
        self.known.is_looking = true;
        let slicing = self.ahead.slicing();
        self.later(move || slicing.known(&request), move |app, found: Option<Option<SliceResult>>| {
            app.known.is_looking = false;
            let is_same = app.desk.workspace().tabs().iter().any(|file| file.id == id && file.editor.plate_revision(&plate) == revision);
            if let Some(result) = found.flatten().filter(|_| is_same) {
                app.desk.workspace_mut().reuse_slice(&id, &plate, result);
            }
        });
    }
}
