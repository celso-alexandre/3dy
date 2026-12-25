use std::collections::BTreeMap;

use slicer_model::{Document, ObjectId, UnitId};
use slicer_project::Notice;

use crate::checks::note;
use crate::view::Differences;

fn pieces(document: &Document) -> BTreeMap<&ObjectId, u32> {
    let mut pieces = BTreeMap::new();
    for placement in document.plates.iter().flat_map(|plate| &plate.placements) {
        *pieces.entry(&placement.object).or_default() += 1;
    }
    pieces
}

pub fn check(document: &Document, when: &str, differences: &mut Differences) {
    let pieces = pieces(document);
    let mut homes: BTreeMap<&ObjectId, usize> = BTreeMap::new();
    for (id, unit) in &document.units {
        if *id != unit.id {
            note(differences, format!("units {when}: id differs from its key"));
        }
        if unit.members.is_empty() {
            note(differences, format!("units {when}: unit without members"));
        }
        let mut needed = 0;
        for member in &unit.members {
            *homes.entry(&member.object).or_default() += 1;
            if !document.objects.contains_key(&member.object) {
                note(differences, format!("units {when}: member does not exist"));
            }
            let placed = pieces.get(&member.object).copied().unwrap_or(0);
            let quantity = member.quantity.get();
            needed = needed.max(placed / quantity + u32::from(placed % quantity > 0));
        }
        if unit.count != needed {
            note(differences, format!("units {when}: count does not match the pieces"));
        }
    }
    for object in document.objects.keys() {
        match homes.get(object) {
            Some(1) => {}
            None => note(differences, format!("units {when}: object in no unit")),
            Some(_) => note(differences, format!("units {when}: object in several units")),
        }
    }
}

pub fn check_reports(saved: &Document, found: &Document, notices: &[Notice], when: &str, differences: &mut Differences) {
    let mut reported: BTreeMap<&UnitId, (u32, u32)> = BTreeMap::new();
    for notice in notices {
        if let Notice::UnitCountChanged { unit, saved, found } = notice
            && reported.insert(unit, (*saved, *found)).is_some()
        {
            note(differences, format!("units {when}: change reported twice"));
        }
    }
    for (id, unit) in &saved.units {
        let now = found.units.get(id).map_or(0, |unit| unit.count);
        match reported.remove(id) {
            None if now != unit.count => note(differences, format!("units {when}: changed count not reported")),
            Some(_) if now == unit.count => note(differences, format!("units {when}: change reported without a change")),
            Some(numbers) if numbers != (unit.count, now) => note(differences, format!("units {when}: wrong numbers in the report")),
            _ => {}
        }
    }
    if !reported.is_empty() {
        note(differences, format!("units {when}: report about an unknown unit"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate::build;
    use crate::library;

    #[test]
    fn broken_units_are_noticed() {
        let folder = std::env::temp_dir().join(format!("slicer-corpus-units-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("input.3mf");
        std::fs::write(&path, build("object-on-two-plates").unwrap().file()).unwrap();
        let document = library::open(&path).unwrap().document;
        std::fs::remove_dir_all(&folder).unwrap();
        let problems = |document: &Document| {
            let mut found = Differences::new();
            check(document, "now", &mut found);
            found.into_keys().collect::<Vec<_>>()
        };
        assert!(problems(&document).is_empty());
        let mut wrong = document.clone();
        let first = wrong.units.keys().next().unwrap().clone();
        wrong.units.get_mut(&first).unwrap().count += 1;
        assert_eq!(problems(&wrong), ["units now: count does not match the pieces"]);
        let mut found = Differences::new();
        check_reports(&document, &wrong, &[], "now", &mut found);
        assert_eq!(found.into_keys().collect::<Vec<_>>(), ["units now: changed count not reported"]);
        wrong.units.remove(&first);
        assert_eq!(problems(&wrong), ["units now: object in no unit"]);
    }
}
