use std::collections::{BTreeMap, BTreeSet};

use slicer_model::{Document, UnitId, settle_units};

use crate::notice::Notice;

pub fn settle(document: &mut Document) -> Vec<Notice> {
    let used: BTreeSet<UnitId> = document.units.keys().cloned().collect();
    let mut number = 0_u64;
    let mut new_unit = || {
        loop {
            number += 1;
            let id = UnitId(format!("u{number}"));
            if !used.contains(&id) {
                return id;
            }
        }
    };
    let changes = settle_units(document, &mut new_unit);
    let saved: BTreeMap<UnitId, u32> = document.units.iter().map(|(id, unit)| (id.clone(), unit.count)).collect();
    let mut notices = Vec::new();
    for (id, unit) in changes {
        let found = unit.as_ref().map_or(0, |unit| unit.count);
        if let Some(saved) = saved.get(&id).copied().filter(|saved| *saved != found) {
            notices.push(Notice::UnitCountChanged { unit: id.clone(), saved, found });
        }
        match unit {
            Some(unit) => document.units.insert(id, unit),
            None => document.units.remove(&id),
        };
    }
    notices
}
