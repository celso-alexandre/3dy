use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};
use slicer_editor::Item;
use slicer_model::{Document, ObjectId, PartId, PlacementId, PlateId, UnitId};

#[derive(Debug, Default)]
pub struct Aliases {
    names: BTreeMap<Item, String>,
    items: HashMap<String, Item>,
    counters: [usize; 5],
}

impl Serialize for Aliases {
    fn serialize<Out: serde::Serializer>(&self, out: Out) -> Result<Out::Ok, Out::Error> {
        (self.names.iter().collect::<Vec<_>>(), self.counters).serialize(out)
    }
}

impl<'de> Deserialize<'de> for Aliases {
    fn deserialize<In: serde::Deserializer<'de>>(from: In) -> Result<Self, In::Error> {
        let (names, counters) = <(Vec<(Item, String)>, [usize; 5])>::deserialize(from)?;
        let items = names.iter().map(|(item, name)| (name.clone(), item.clone())).collect();
        Ok(Self { names: names.into_iter().collect(), items, counters })
    }
}

impl Aliases {
    pub fn of(document: &Document) -> Self {
        let mut aliases = Self::default();
        aliases.learn(document);
        aliases
    }

    pub fn learn(&mut self, document: &Document) {
        for report in slicer_editor::unit_report(document) {
            self.unit(&report.unit);
            report.members.iter().for_each(|member| drop(self.object(&member.object)));
        }
        for plate in &document.plates {
            self.plate(&plate.id);
            plate.placements.iter().for_each(|placement| drop(self.piece(&placement.id)));
        }
        document.unplaced.iter().for_each(|placement| drop(self.piece(&placement.id)));
        for object in document.objects.values() {
            object.parts.iter().for_each(|part| drop(self.part(&object.id, &part.id)));
        }
    }

    pub fn name(&mut self, item: &Item) -> String {
        if let Some(name) = self.names.get(item) {
            return name.clone();
        }
        let (kind, letter) = match item {
            Item::Plate(_) => (0, "p"),
            Item::Unit(_) => (1, "u"),
            Item::Object(_) => (2, "o"),
            Item::Piece(_) => (3, "s"),
            Item::Part(..) => (4, "t"),
            _ => return String::new(),
        };
        self.counters[kind] += 1;
        let name = format!("{letter}{}", self.counters[kind]);
        self.names.insert(item.clone(), name.clone());
        self.items.insert(name.clone(), item.clone());
        name
    }

    pub fn known(&self, item: &Item) -> Option<&String> {
        self.names.get(item)
    }

    pub fn item(&self, name: &str) -> Option<&Item> {
        self.items.get(name)
    }

    pub fn plate(&mut self, id: &PlateId) -> String {
        self.name(&Item::Plate(id.clone()))
    }

    pub fn unit(&mut self, id: &UnitId) -> String {
        self.name(&Item::Unit(id.clone()))
    }

    pub fn object(&mut self, id: &ObjectId) -> String {
        self.name(&Item::Object(id.clone()))
    }

    pub fn piece(&mut self, id: &PlacementId) -> String {
        self.name(&Item::Piece(id.clone()))
    }

    pub fn part(&mut self, object: &ObjectId, id: &PartId) -> String {
        self.name(&Item::Part(object.clone(), id.clone()))
    }
}
