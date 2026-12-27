use slicer_editor::{Command, Section, SlotChange, effective};
use slicer_mcp::Knowledge;
use slicer_model::exchange::FilamentRecord;
use slicer_model::{Color, Document, ObjectId, PlateId, SettingValue, Settings, SlotIndex};
use slicer_profiles::palette_references;
use slicer_project::{Importance, Notice, PlateDoubt, SettingPlace, UnlinkReason};

use crate::color;
use slicer_view::scene::rgb;
use crate::text::{fill, text};

#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    ShowPlate(usize),
    Run(Vec<Command>),
    RestoreUnits { object: ObjectId, count: usize },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub words: String,
    pub needs_attention: bool,
    pub choices: Vec<(String, Choice)>,
    pub notices: Vec<usize>,
}

const LONGEST_VALUE: usize = 40;

pub fn value_words(value: &SettingValue) -> String {
    let joined = match value {
        SettingValue::One(value) => value.clone(),
        SettingValue::Many(values) if values.iter().all(|value| Some(value) == values.first()) => values.first().cloned().unwrap_or_default(),
        SettingValue::Many(values) => values.join(", "),
    };
    let line = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    let line = if line.parse::<f64>().is_ok() { slicer_language::decimal(&line) } else { line };
    match line.char_indices().nth(LONGEST_VALUE) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None if line.is_empty() => text("notice.nothing").to_owned(),
        None => line,
    }
}

pub fn setting_words(key: &str) -> String {
    Knowledge::standard().get(key).map_or_else(|| key.to_owned(), |known| slicer_language::inside_a_sentence(known.name))
}

fn names_filament(key: &str) -> bool {
    palette_references().any(|known| known == key)
}

fn color_words(found: Color) -> String {
    slicer_language::inside_a_sentence(color::name(rgb(found)))
}

fn plate_words(label: &str, position: usize) -> String {
    let word = text("notice.plate_word");
    let named = label.trim().split_once(' ').filter(|(first, _)| first.to_lowercase() == word.to_lowercase()).map_or(label.trim(), |(_, rest)| rest);
    if named.is_empty() { format!("{word} {}", position + 1) } else { format!("{word} {named}") }
}

struct Reader<'a> {
    document: &'a Document,
    filaments: &'a [FilamentRecord],
}

impl Reader<'_> {
    fn position(&self, id: &PlateId) -> Option<usize> {
        self.document.plates.iter().position(|plate| plate.id == *id)
    }

    fn plate(&self, id: &PlateId) -> String {
        let Some(position) = self.position(id) else { return text("notice.a_plate").to_owned() };
        plate_words(&self.document.plates[position].label, position)
    }

    fn plates(&self, ids: &[PlateId]) -> String {
        ids.iter().map(|id| self.plate(id)).collect::<Vec<_>>().join(", ")
    }

    fn object(&self, id: &ObjectId) -> String {
        let name = self.document.objects.get(id).and_then(|object| readable_name(&object.name));
        name.unwrap_or_else(|| text("notice.a_piece").to_owned())
    }

    fn show(&self, plate: &PlateId) -> Vec<(String, Choice)> {
        let position = self.position(plate);
        position.map(|position| (text("notice.show_plate").to_owned(), Choice::ShowPlate(position))).into_iter().collect()
    }

    fn number(value: &SettingValue) -> Option<u8> {
        let SettingValue::One(number) = value else { return None };
        number.trim().parse().ok()
    }

    fn record(&self, number: u8) -> Option<&FilamentRecord> {
        self.filaments.iter().find(|record| record.position.0 == number)
    }

    fn on_plate(&self, plate: usize, key: &str, value: &SettingValue) -> Option<SettingValue> {
        if !names_filament(key) {
            return Some(value.clone());
        }
        let number = Self::number(value)?;
        if number == 0 {
            return Some(value.clone());
        }
        let record = self.record(number)?;
        let palette = &self.document.plates[plate].settings.palette;
        let alike = |same_kind: bool| {
            palette.iter().position(|slot| {
                let kind = effective(&self.document.profiles, &slot.filament, "filament_type").map(slicer_view::scene::first);
                rgb(slot.color) == rgb(record.color) && (!same_kind || kind == Some(record.kind.as_str()))
            })
        };
        let slot = alike(true).or_else(|| alike(false))?;
        Some(SettingValue::One((slot + 1).to_string()))
    }

    fn found_words(&self, key: &str, value: &SettingValue) -> String {
        if !names_filament(key) {
            return value_words(value);
        }
        match Self::number(value) {
            Some(0) => text("notice.piece_color").to_owned(),
            Some(number) => self.record(number).map_or_else(
                || text("notice.unknown_roll").to_owned(),
                |record| fill("notice.roll", &[("color", &color_words(record.color)), ("kind", &record.kind)]),
            ),
            None => text("notice.unknown_roll").to_owned(),
        }
    }

    fn change(&self, plate: &PlateId, key: &str, value: Option<&SettingValue>) -> Option<Command> {
        let position = self.position(plate)?;
        let value = match value {
            Some(value) => Some(self.on_plate(position, key, value)?),
            None => None,
        };
        let settings = &self.document.plates[position].settings;
        let sections = [(Section::Process, &settings.process), (Section::Printer, &settings.printer)];
        let (section, _) = sections.into_iter().find(|(_, used)| effective(&self.document.profiles, used, key).is_some())?;
        let reset = if value.is_none() { vec![key.to_owned()] } else { Vec::new() };
        let set: Settings = value.map(|value| (key.to_owned(), value)).into_iter().collect();
        Some(Command::ChangeSettings { plate: plate.clone().into(), section, set, reset })
    }

    fn doubt(&self, doubt: &PlateDoubt) -> String {
        match doubt {
            PlateDoubt::LabelOnly | PlateDoubt::WeakMatch | PlateDoubt::CloseRivals { .. } => text("notice.doubt_match").to_owned(),
            PlateDoubt::LabelOfAnotherPlate { .. } => text("notice.doubt_label").to_owned(),
            PlateDoubt::PiecesFromSeveralPlates { .. } => text("notice.doubt_mixed").to_owned(),
            PlateDoubt::PieceUnclear { .. } => text("notice.doubt_piece").to_owned(),
            PlateDoubt::FilamentUnclear { .. } => text("notice.doubt_color").to_owned(),
        }
    }

    fn row(&self, notice: &Notice) -> Option<(String, Vec<(String, Choice)>)> {
        let none = Vec::new;
        let one = |key: &str, choice: Option<Choice>| choice.map(|choice| (text(key).to_owned(), choice)).into_iter().collect::<Vec<_>>();
        let run = |command: Option<Command>| command.map(|command| Choice::Run(vec![command]));
        Some(match notice {
            Notice::ProjectMissing => (text("notice.project_missing").to_owned(), none()),
            Notice::ProjectDamaged { .. } => (text("notice.project_damaged").to_owned(), none()),
            Notice::ProjectNewer { .. } => (text("notice.project_newer").to_owned(), none()),
            Notice::CheckPlate { plate, doubts } => {
                let mut reasons: Vec<String> = doubts.iter().map(|doubt| self.doubt(doubt)).collect();
                reasons.dedup();
                (fill("notice.check_plate", &[("plate", &self.plate(plate)), ("reason", &reasons.join("; "))]), self.show(plate))
            }
            Notice::PlateAdded { plate, settings_from: Some(from) } => {
                (fill("notice.plate_added_like", &[("plate", &self.plate(plate)), ("from", &self.plate(from))]), self.show(plate))
            }
            Notice::PlateAdded { plate, settings_from: None } => (fill("notice.plate_added", &[("plate", &self.plate(plate))]), self.show(plate)),
            Notice::PlateDetached { plate, label, .. } => {
                let back = Command::ReattachPlate { plate: plate.clone(), at: None, with_pieces: true };
                let discard = Command::DiscardDetached { plate: plate.clone() };
                let choices = [("notice.bring_back", back), ("notice.forget", discard)];
                let choices = choices.map(|(key, command)| (text(key).to_owned(), Choice::Run(vec![command]))).into();
                (fill("notice.plate_detached", &[("plate", &plate_words(label, 0))]), choices)
            }
            Notice::PieceMoved { object, to: Some(to), .. } => {
                (fill("notice.piece_moved", &[("piece", &self.object(object)), ("plate", &self.plate(to))]), self.show(to))
            }
            Notice::PieceMoved { object, to: None, .. } => (fill("notice.piece_outside", &[("piece", &self.object(object))]), none()),
            Notice::ObjectAmbiguous { object, .. } => (fill("notice.piece_unclear", &[("piece", &self.object(object))]), none()),
            Notice::ObjectRemoved { name, .. } => {
                let name = readable_name(name).unwrap_or_else(|| text("notice.a_piece").to_owned());
                (fill("notice.piece_removed", &[("piece", &name)]), none())
            }
            Notice::ObjectUnlinked { object, reason, .. } => {
                let reason = match reason {
                    UnlinkReason::Repainted => text("notice.repainted"),
                    UnlinkReason::Reshaped => text("notice.reshaped"),
                    UnlinkReason::SettingsChanged => text("notice.settings_changed"),
                };
                (fill("notice.piece_unlinked", &[("piece", &self.object(object)), ("reason", reason)]), none())
            }
            Notice::UnitCountChanged { unit, saved, found } => {
                let object = self.document.units.get(unit).and_then(|unit| unit.members.first()).map(|member| member.object.clone());
                let restore = object.filter(|_| *saved > 0).map(|object| Choice::RestoreUnits { object, count: *saved as usize });
                let numbers = [("saved", &*saved.to_string()), ("found", &*found.to_string())];
                let label = fill("notice.restore_units", &numbers);
                (fill("notice.units_changed", &numbers), restore.map(|choice| (label, choice)).into_iter().collect())
            }
            Notice::ProjectSettingChanged { setting, found, plates, .. } => {
                let commands: Vec<Command> = plates.iter().filter_map(|plate| self.change(plate, setting, Some(found))).collect();
                let values = [("setting", &*setting_words(setting)), ("value", &*self.found_words(setting, found)), ("plates", &*self.plates(plates))];
                (fill("notice.setting_kept", &values), one("notice.use_theirs", (!commands.is_empty()).then_some(Choice::Run(commands))))
            }
            Notice::PlateSettingChanged { plate, setting, found: Some(found), .. } => {
                let values = [("setting", &*setting_words(setting)), ("value", &*self.found_words(setting, found)), ("plates", &*self.plate(plate))];
                (fill("notice.setting_kept", &values), one("notice.use_theirs", run(self.change(plate, setting, Some(found)))))
            }
            Notice::PlateSettingChanged { found: None, .. } => return None,
            Notice::OverrideChanged { object, part, setting, written, found, .. } => {
                let set: Settings = written.iter().map(|value| (setting.clone(), value.clone())).collect();
                let reset = if written.is_none() { vec![setting.clone()] } else { Vec::new() };
                let back = Command::ChangeOverrides { object: object.clone().into(), part: part.clone().map(Into::into), set, reset };
                let values = [("piece", &*self.object(object)), ("setting", &*setting_words(setting)), ("value", &*self.found_words(setting, found))];
                (fill("notice.piece_setting", &values), one("notice.use_before", (!names_filament(setting)).then_some(Choice::Run(vec![back]))))
            }
            Notice::OverrideRemoved { object, setting, .. } => {
                (fill("notice.piece_setting_kept", &[("piece", &self.object(object)), ("setting", &setting_words(setting))]), none())
            }
            Notice::ColorChanged { plate, slot, written, found } => {
                let slot = SlotIndex(u8::try_from(*slot).ok()?);
                let change = SlotChange { color: Some(*written), ..SlotChange::default() };
                let back = Command::ChangeColor { plate: plate.clone().into(), slot, change };
                let values = [("plate", &*self.plate(plate)), ("before", &*color_words(*written)), ("after", &*color_words(*found))];
                (fill("notice.color_changed", &values), one("notice.use_before", Some(Choice::Run(vec![back]))))
            }
            Notice::FilamentChanged { plate, written, .. } => {
                (fill("notice.filament_kept", &[("plate", &self.plate(plate)), ("color", &color_words(written.color))]), none())
            }
            Notice::SlotAdded { plate, color, .. } => {
                (fill("notice.color_added", &[("plate", &self.plate(plate)), ("color", &color_words(*color))]), self.show(plate))
            }
            Notice::CustomGcode { place, setting, .. } => {
                let plate = match place {
                    SettingPlace::Printer { plate } | SettingPlace::Process { plate } | SettingPlace::Slot { plate, .. } => self.plate(plate),
                    SettingPlace::Shelf { .. } | SettingPlace::Object { .. } => text("notice.the_file").to_owned(),
                };
                (fill("notice.own_commands", &[("plate", &plate), ("setting", &setting_words(setting))]), none())
            }
            Notice::ProfileRepaired { .. } => return None,
        })
    }
}

pub fn rows(document: &Document, notices: &[Notice], filaments: &[FilamentRecord]) -> Vec<Row> {
    let reader = Reader { document, filaments };
    let mut rows: Vec<(Importance, Row)> = Vec::new();
    for (position, notice) in notices.iter().enumerate().filter(|(_, notice)| notice.importance() != Importance::Detail) {
        let importance = notice.importance();
        if let Some((words, choices)) = reader.row(notice) {
            match rows.iter_mut().find(|(_, known)| known.words == words && known.choices == choices) {
                Some((_, known)) => known.notices.push(position),
                None => rows.push((importance, Row { words, needs_attention: importance == Importance::Check, choices, notices: vec![position] })),
            }
        }
    }
    rows.sort_by_key(|(importance, _)| std::cmp::Reverse(*importance));
    rows.into_iter().map(|(_, row)| row).collect()
}

pub use slicer_mcp::readable_name;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn internal_names_never_reach_the_screen() {
        for name in ["assemble_1", "Object 12", "mesh.stl", "", "  ", "a", "123", "Part_3.stl", "obj_1.obj", "9c06b88626ca2b18185daf8d.stl A"] {
            assert_eq!(readable_name(name), None, "{name}");
        }
        for (name, words) in [("Boneca_nova.stl", "Boneca nova"), ("tampa v2", "tampa v2"), ("Object holder", "Object holder")] {
            assert_eq!(readable_name(name).as_deref(), Some(words));
        }
    }

    #[test]
    fn the_word_for_plate_is_said_once() {
        let word = text("notice.plate_word");
        assert_eq!(plate_words("", 1), format!("{word} 2"));
        assert_eq!(plate_words(&format!("{} 7", word.to_uppercase()), 1), format!("{word} 7"));
        assert_eq!(plate_words(" Azul ", 1), format!("{word} Azul"));
    }

    #[test]
    fn long_and_repeated_values_are_short() {
        let many = |values: &[&str]| SettingValue::Many(values.iter().map(|value| (*value).to_owned()).collect());
        assert_eq!(value_words(&many(&["200", "200"])), "200");
        assert_eq!(value_words(&many(&["200", "150"])), "200, 150");
        assert_eq!(value_words(&SettingValue::One("0.24".to_owned())), "0,24");
        assert_eq!(value_words(&SettingValue::One("x\n y".to_owned())), "x y");
        assert_eq!(value_words(&SettingValue::One("\u{e9}".repeat(100))).chars().count(), LONGEST_VALUE + 1);
    }

    #[test]
    fn every_notice_that_matters_becomes_a_sentence_and_choices_run() {
        let mut document = crate::edits::tests::sample();
        let plate = document.plates[0].id.clone();
        let gone = document.plates.remove(1);
        document.detached.push(gone.clone());
        let value = |text: &str| SettingValue::One(text.to_owned());
        let notices = [
            Notice::PlateDetached { plate: gone.id.clone(), label: "B".to_owned(), pieces: Vec::new() },
            Notice::ProjectSettingChanged {
                setting: "layer_height".to_owned(),
                written: value("0.2"),
                found: value("0.28"),
                plates: vec![plate.clone()],
                deliberate: true,
            },
            Notice::PlateSettingChanged { plate: plate.clone(), setting: "wall_loops".to_owned(), written: None, found: None },
            Notice::CheckPlate { plate: plate.clone(), doubts: vec![PlateDoubt::WeakMatch, PlateDoubt::LabelOnly] },
        ];
        let rows = rows(&document, &notices, &[]);
        assert_eq!(rows.iter().map(|row| row.choices.len()).collect::<Vec<_>>(), [1, 2, 1]);
        assert!(rows[0].needs_attention && rows.iter().all(|row| !row.words.contains(['{', '?'])));
        let mut editor = slicer_editor::Editor::new(document);
        for (_, choice) in rows.iter().flat_map(|row| row.choices.first()) {
            if let Choice::Run(commands) = choice {
                editor.run(slicer_editor::Batch::new(slicer_editor::Origin::Person, "test", commands.clone())).expect("the choice runs");
            }
        }
        assert_eq!(editor.document().plates.len(), 2);
        assert_eq!(editor.document().plates[0].settings.process.changes["layer_height"], value("0.28"));
    }

    #[test]
    fn a_filament_number_from_the_file_becomes_the_roll_of_each_plate() {
        let mut document = crate::edits::tests::sample();
        let one = |text: &str| SettingValue::One(text.to_owned());
        document.profiles.values_mut().for_each(|profile| drop(profile.values.insert("support_filament".to_owned(), one("0"))));
        document.plates[1].settings.palette.reverse();
        let wanted = document.plates[0].settings.palette[1].color;
        let record = |position: u8, color: Color| FilamentRecord {
            position: slicer_model::exchange::FileFilament(position),
            color,
            kind: "PLA".to_owned(),
            preset: String::new(),
        };
        let other = Color { red: 1, green: 2, blue: 3, alpha: 255 };
        let filaments = [record(1, other), record(5, wanted)];
        let plates: Vec<PlateId> = document.plates.iter().map(|plate| plate.id.clone()).collect();
        let notice = |found: &str| Notice::ProjectSettingChanged {
            setting: "support_filament".to_owned(),
            written: one("0"),
            found: one(found),
            plates: plates.clone(),
            deliberate: true,
        };
        let row = |found: &str| rows(&document, &[notice(found)], &filaments).remove(0);
        let shown = row("5");
        assert!(shown.words.contains(&color_words(wanted)) && !shown.words.contains('5'), "{}", shown.words);
        let [(_, Choice::Run(commands))] = &shown.choices[..] else { panic!("{:?}", shown.choices) };
        let mut editor = slicer_editor::Editor::new(document.clone());
        editor.run(slicer_editor::Batch::new(slicer_editor::Origin::Person, "test", commands.clone())).expect("the choice runs");
        for plate in &editor.document().plates {
            let SettingValue::One(slot) = &plate.settings.process.changes["support_filament"] else { panic!("one value") };
            let slot: usize = slot.parse().expect("a number");
            assert_eq!(plate.settings.palette[slot - 1].color, wanted);
        }
        assert!(row("1").choices.is_empty() && row("9").choices.is_empty());
        assert!(row("9").words.contains(text("notice.unknown_roll")));
        assert!(row("0").words.contains(text("notice.piece_color")));
    }
}
