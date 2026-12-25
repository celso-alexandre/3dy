use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde_json::{Value, json};
use slicer_editor::Origin;
use slicer_model::exchange::{APPLICATION_NAME, PROJECT_ENTRY};
use slicer_model::{Document, Object, Plate};
use slicer_package::{Limits, Package, paint};

use crate::document::Reader;
use crate::edits::{self, Attempt};
use crate::leaves;
use crate::library::{self, Opened};
use crate::mutate;
use crate::reader::{Facts, text};
use crate::view::{self, Aspects, Differences, View};

pub enum Outcome {
    Checked(Differences),
    Refused(String),
    Skipped(&'static str),
}

pub struct Bench {
    pub path: PathBuf,
    pub folder: PathBuf,
    pub original: Result<Facts, String>,
    pub opened: Option<Opened>,
    pub reader: Reader,
}

pub fn note(differences: &mut Differences, kind: impl Into<String>) {
    *differences.entry(kind.into()).or_default() += 1;
}

pub fn generic(entry: &str) -> String {
    let mut name = String::new();
    for letter in entry.chars() {
        if !letter.is_ascii_digit() {
            name.push(letter);
        } else if !name.ends_with('#') {
            name.push('#');
        }
    }
    if let Some(rest) = name.strip_prefix("Auxiliaries/") {
        return if rest.starts_with(APPLICATION_NAME) { name } else { "Auxiliaries/*".to_owned() };
    }
    let known = ["3D/", "Metadata/plate_", "Metadata/top_", "Metadata/pick_", "_rels/", "[Content", "Metadata/_rels/"];
    let settings = [
        "Metadata/model_settings.config",
        "Metadata/project_settings.config",
        "Metadata/slice_info.config",
        "Metadata/filament_sequence.json",
        "Metadata/cut_information.xml",
        "Metadata/layer_heights_profile.txt",
        "Metadata/layer_config_ranges.xml",
        "Metadata/brim_ear_points.txt",
        "Metadata/custom_gcode_per_layer.xml",
    ];
    if known.iter().any(|known| entry.starts_with(known)) || settings.contains(&name.as_str()) { name } else { "other entry".to_owned() }
}

pub fn compare_entries(before: &Facts, after: &Facts, differences: &mut Differences, mut allowed: impl FnMut(&str) -> bool) {
    let saved: BTreeSet<&str> = after.entries.values().map(|entry| entry.content.as_str()).chain(after.repeated.values().flatten().map(String::as_str)).collect();
    let copies: BTreeSet<&str> = before.repeated.values().flatten().map(String::as_str).collect();
    for (name, _) in before.repeated.iter().filter(|(name, copies)| !allowed(name) && !copies.iter().all(|copy| saved.contains(copy.as_str()))) {
        note(differences, format!("copy lost: {}", generic(name)));
    }
    for (name, entry) in before.entries.iter().filter(|(name, _)| !before.repeated.contains_key(*name)) {
        match after.entries.get(name) {
            None if !allowed(name) => note(differences, format!("entry lost: {}", generic(name))),
            Some(other) if other.content != entry.content && !allowed(name) => note(differences, format!("entry changed: {}", generic(name))),
            _ => {}
        }
    }
    for (name, entry) in after.entries.iter().filter(|(name, _)| !before.entries.contains_key(*name)) {
        if !allowed(name) && !copies.contains(entry.content.as_str()) {
            note(differences, format!("entry added: {}", generic(name)));
        }
    }
}

fn container(bench: &Bench) -> Result<Outcome, String> {
    let original = bench.original.as_ref().map_err(Clone::clone)?;
    let mut differences = Differences::new();
    let mut package = match Package::read(&bench.path) {
        Ok(package) => package,
        Err(error) => return Ok(Outcome::Refused(format!("package: {}", variant(&error)))),
    };
    let seen: BTreeSet<&str> = package.entries().filter(|name| !name.ends_with('/')).collect();
    for (name, entry) in &original.entries {
        if !seen.contains(name.as_str()) {
            note(&mut differences, format!("not listed: {}", generic(name)));
        } else {
            match package.bytes(name) {
                Ok(bytes) if crate::digest::of(&bytes) == entry.content => {}
                Ok(bytes) if original.repeated.get(name).is_some_and(|copies| copies.contains(&crate::digest::of(&bytes))) => {}
                Ok(_) => note(&mut differences, format!("wrong bytes: {}", generic(name))),
                Err(_) => note(&mut differences, format!("unreadable: {}", generic(name))),
            }
        }
    }
    let target = bench.folder.join("container.3mf");
    package.write(&target).map_err(|error| format!("write: {}", variant(&error)))?;
    if std::fs::read(&target).ok() != std::fs::read(&bench.path).ok() {
        let after = Facts::read(&target)?;
        for (name, entry) in &original.entries {
            match after.entries.get(name) {
                Some(other) if other == entry => {}
                Some(_) => note(&mut differences, format!("stored bytes changed: {}", generic(name))),
                None => note(&mut differences, format!("entry lost: {}", generic(name))),
            }
        }
    }
    package.set("Metadata/slicer_corpus.txt", b"added".to_vec());
    package.set("3D/3dmodel.model", b"replaced".to_vec());
    package.write(&target).map_err(|error| format!("write: {}", variant(&error)))?;
    let container = crate::container::Container::read(std::fs::read(&target).map_err(|error| error.kind().to_string())?)?;
    let (contents, entries) = container.contents()?;
    if contents.get("3D/3dmodel.model").map(Vec::as_slice) != Some(b"replaced") || contents.get("Metadata/slicer_corpus.txt").map(Vec::as_slice) != Some(b"added") {
        note(&mut differences, "edited entry is wrong");
    }
    for (name, entry) in original.entries.iter().filter(|(name, _)| *name != "3D/3dmodel.model") {
        if entries.get(name) != Some(entry) {
            note(&mut differences, format!("edit touched another entry: {}", generic(name)));
        }
    }
    Ok(Outcome::Checked(differences))
}

fn codec(bench: &Bench) -> Result<Outcome, String> {
    let original = bench.original.as_ref().map_err(Clone::clone)?;
    let mut differences = Differences::new();
    let mut texts: BTreeSet<&str> = BTreeSet::new();
    for mesh in original.shapes.values().filter_map(|shape| shape.mesh.as_ref()) {
        texts.extend(mesh.paint.iter().flat_map(|paint| paint.texts.iter().map(String::as_str)));
    }
    if texts.is_empty() {
        return Ok(Outcome::Skipped("no paint"));
    }
    let map = |state: u8| if state == 0 { 0 } else { (state + 16) % 40 + 1 };
    for text in texts {
        let Some(area) = leaves::read(text) else {
            if paint::decode(text).is_ok() {
                note(&mut differences, "decodes what we cannot");
            }
            continue;
        };
        let Ok(tree) = paint::decode(text) else {
            note(&mut differences, "does not decode");
            continue;
        };
        if !paint::encode(&tree).eq_ignore_ascii_case(text) {
            note(&mut differences, "encode differs from the original");
        }
        let mut states = BTreeSet::new();
        area.states(&mut |state| {
            states.insert(state);
        });
        let theirs: BTreeSet<u32> = paint::states(text).unwrap_or_default().into_iter().map(u32::from).collect();
        if theirs != states {
            note(&mut differences, "states differ");
        }
        let expected = area.resolve(&|state| map(state as u8).to_string());
        match paint::renumber(text, map).ok().and_then(|text| leaves::read(&text)) {
            Some(renumbered) if renumbered.resolve(&|state| state.to_string()) == expected => {}
            _ => note(&mut differences, "renumber differs"),
        }
    }
    Ok(Outcome::Checked(differences))
}

pub fn variant(error: &impl std::fmt::Debug) -> String {
    let text = format!("{error:?}");
    let mut words = Vec::new();
    for word in text.split(|letter: char| !letter.is_ascii_alphanumeric()).filter(|word| !word.is_empty()) {
        if !word.starts_with(|letter: char| letter.is_ascii_uppercase()) || words.len() == 3 {
            break;
        }
        words.push(word);
    }
    words.join(" ")
}

const RESAVES: [&str; 4] = ["fewer pieces", "more pieces", "no pieces", "an extra plate"];

fn resave_elsewhere(path: &Path, target: &Path, kind: &str) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|error| error.kind().to_string())?;
    let package = Package::read(path).map_err(|error| variant(&error))?;
    let content = |name: &str| package.bytes(name).map(|content| String::from_utf8_lossy(&content).into_owned());
    let model = content(crate::reader::MAIN_MODEL).map_err(|_| "no main model")?;
    let settings = content(crate::reader::MODEL_SETTINGS).map_err(|_| "no plate settings")?;
    let item = |from: usize| -> Option<std::ops::Range<usize>> {
        let start = from + model[from..].find("<item ")?;
        Some(start..start + model[start..].find("/>")? + 2)
    };
    let first = item(0).ok_or("no items")?;
    let (model, settings) = match kind {
        "fewer pieces" => (format!("{}{}", &model[..first.start], &model[first.end..]), settings),
        "more pieces" => (format!("{}{}{}", &model[..first.end], &model[first.clone()], &model[first.end..]), settings),
        "no pieces" => {
            let end = model.find("</build>").ok_or("no build")?;
            (format!("{}{}", &model[..first.start], &model[end..]), settings)
        }
        _ => (model, settings.replacen("</config>", "<plate><metadata key=\"plater_id\" value=\"900\"/><metadata key=\"plater_name\" value=\"\"/></plate></config>", 1)),
    };
    let changed = [(crate::reader::MAIN_MODEL.to_owned(), model.into_bytes()), (crate::reader::MODEL_SETTINGS.to_owned(), settings.into_bytes())];
    let packed = crate::generate::repack(&bytes, &changed)?;
    std::fs::write(target, packed).map_err(|error| error.kind().to_string())
}

fn units_elsewhere(bench: &mut Bench) -> Result<Outcome, String> {
    let (ours, theirs) = (bench.folder.join("units.3mf"), bench.folder.join("units-elsewhere.3mf"));
    let choice = bench.path.as_os_str().len();
    let opened = bench.opened()?;
    let edited = match edits::attempt("unit", opened.document.clone(), choice) {
        Ok(Attempt::Done(edited)) => edited,
        Ok(Attempt::NotPossible(reason)) => return Ok(Outcome::Skipped(reason)),
        Err(reason) => return Err(reason),
    };
    library::save(edited.editor.document(), opened, &ours)?;
    let saved = library::open(&ours)?;
    let mut differences = Differences::new();
    for kind in RESAVES {
        resave_elsewhere(&ours, &theirs, kind)?;
        let again = match library::open(&theirs) {
            Err(reason) if kind == "no pieces" && reason.contains("NoObjects") => continue,
            again => again.map_err(|error| format!("{kind}: {error}"))?,
        };
        let when = format!("with {kind} from another app");
        crate::units::check(&again.document, &when, &mut differences);
        crate::units::check_reports(&saved.document, &again.document, &again.notices, &when, &mut differences);
    }
    Ok(Outcome::Checked(differences))
}

const LOOSE: Aspects = Aspects { values: false, attachments: false, colors: true, unplaced_colors: true, recentered: false };

fn merge(differences: &mut Differences, prefix: &str, other: Differences) {
    for (kind, count) in other {
        *differences.entry(format!("{prefix}{kind}")).or_default() += count;
    }
}

impl Bench {
    fn opened(&mut self) -> Result<&Opened, String> {
        if self.opened.is_none() {
            self.opened = Some(library::open(&self.path)?);
        }
        self.opened.as_ref().ok_or_else(|| "not opened".to_owned())
    }

    fn opened_view(&mut self) -> Result<View, String> {
        self.opened()?;
        let Self { opened, reader, .. } = self;
        opened.as_ref().map(|opened| reader.view(&opened.document)).ok_or_else(|| "not opened".to_owned())
    }
}

fn load(bench: &mut Bench) -> Result<Outcome, String> {
    let document = bench.opened_view()?;
    let facts = bench.original.as_ref().map_err(Clone::clone)?;
    if facts.unit != "millimeter" {
        return Ok(Outcome::Skipped("other unit"));
    }
    let file = View::of(facts);
    let (file, document) = if file.unknown_places > 0 { (file.pooled(), document.pooled()) } else { (file, document) };
    let mut differences = view::compare(&file, &document, Aspects { values: bench.opened.as_ref().is_some_and(|opened| !opened.has_project), attachments: false, ..LOOSE });
    if file.missing_colors != document.missing_colors {
        note(&mut differences, "colors without a filament");
    }
    if bench.opened.as_ref().is_some_and(|opened| !opened.has_project) {
        for (file, plate) in file.plates.iter().zip(&document.plates) {
            for (key, value) in file.values.iter().filter(|(key, _)| !view::REPLACED_BY_OBJECT.contains(&key.as_str()) && !plate.palette.is_empty()) {
                match plate.values.get(key) {
                    Some(other) if view::same_value(value, other) => {}
                    Some(other) if key == "transmittance_matrix" && is_part_of(other, value, plate.palette.len()) => {}
                    Some(_) => note(&mut differences, format!("plate setting changed: {key}")),
                    None if (0..plate.palette.len()).any(|slot| plate.values.contains_key(&format!("slot {slot} {key}"))) => {
                        let known: Vec<&str> = value.split(',').collect();
                        let wrong = |slot: usize| plate.values.get(&format!("slot {slot} {key}")).is_some_and(|value| !value.split(',').all(|value| known.contains(&value)));
                        if (0..plate.palette.len()).any(wrong) {
                            note(&mut differences, format!("filament setting changed: {key}"));
                        }
                    }
                    None if view::is_private(key) => {}
                    None if view::belongs_to_plate(key) => note(&mut differences, format!("plate setting missing: {key}")),
                    None => {}
                }
            }
        }
    }
    Ok(Outcome::Checked(differences))
}

fn is_part_of(part: &str, table: &str, colors: usize) -> bool {
    let known: Vec<&str> = table.split(',').collect();
    part.split(',').count() == colors * colors && part.split(',').all(|value| known.contains(&value))
}

const OWNED: [&str; 4] = ["_rels/.rels", "[Content_Types].xml", "Metadata/model_settings.config", "Metadata/project_settings.config"];

fn only_marked(before: &Facts, after: &Facts) -> bool {
    let foreign = matches!(crate::harness::family(&before.application), "other" | "unknown");
    before.root == after.root
        && (before.model_without_ours == after.model_without_ours || foreign && before.model_without_application == after.model_without_application)
}

fn ours(name: &str) -> bool {
    name.strip_prefix("Auxiliaries/").is_some_and(|rest| rest.starts_with(APPLICATION_NAME))
}

fn old_slice(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    ["metadata/slice_info.config", "metadata/filament_sequence.json", "metadata/_rels/model_settings.config.rels"].contains(&name.as_str())
        || name.starts_with("metadata/")
            && (name.contains("plate_") || name.contains("top_") || name.contains("pick_") || name.contains("pattern"))
            && [".gcode", ".md5", ".json", ".png", ".svg"].iter().any(|ending| name.ends_with(ending))
}

fn document_of(bench: &Bench) -> Result<&Document, String> {
    bench.opened.as_ref().map(|opened| &opened.document).ok_or_else(|| "not opened".to_owned())
}

fn untouched(bench: &mut Bench) -> Result<Outcome, String> {
    let target = bench.folder.join("untouched.3mf");
    let opened = bench.opened()?;
    library::save(&opened.document, opened, &target)?;
    let after = Facts::read(&target)?;
    let before = bench.original.as_ref().map_err(Clone::clone)?;
    let mut differences = Differences::new();
    compare_entries(before, &after, &mut differences, |_| false);
    inventory(before, &after, &mut differences, &[]);
    let again = library::open(&target)?;
    crate::units::check(&again.document, "after an untouched save", &mut differences);
    crate::units::check_reports(document_of(bench)?, &again.document, &again.notices, "after an untouched save", &mut differences);
    let before = bench.original.as_ref().map_err(Clone::clone)?;
    merge(&mut differences, "file: ", compare_files(&View::of(before), &View::of(&after), Aspects { attachments: true, ..LOOSE }));
    project_values(before, &after, &mut differences);
    Ok(Outcome::Checked(differences))
}

fn project_values(before: &Facts, after: &Facts, differences: &mut Differences) {
    let purge = before.list("flush_volumes_matrix");
    let filaments = before.list("filament_colour").len().max(1);
    let damaged_purge = !purge.len().is_multiple_of(filaments * filaments) || purge.iter().enumerate().any(|(cell, volume)| (cell % (filaments * filaments)).is_multiple_of(filaments + 1) && volume.parse() != Ok(0.0));
    for (key, value) in &before.project {
        if damaged_purge && key == "flush_volumes_matrix" {
            continue;
        }
        match after.project.get(key) {
            None => note(differences, format!("project setting lost: {key}")),
            Some(other) if other != value && key != "different_settings_to_system" => {
                let shape = if view::same_value(&text(value), &text(other)) { "reshaped" } else { "changed" };
                note(differences, format!("project setting {shape}: {key}"));
            }
            Some(_) => {}
        }
    }
}

fn inventory(before: &Facts, after: &Facts, differences: &mut Differences, volatile: &[&str]) {
    for (item, count) in &before.inventory {
        let left = after.inventory.get(item).copied().unwrap_or(0);
        if left < *count {
            let mut fields = item.split('\t');
            let (Some(entry), Some(place)) = (fields.next(), fields.next()) else { continue };
            let value = fields.next().unwrap_or("");
            let above_list = place.contains("[extruder]@value") && value.parse::<usize>().is_ok_and(|filament| filament == 0 || filament > before.list("filament_settings_id").len());
            let listed: usize = before.plates.iter().map(|plate| plate.instances.len()).sum();
            let stale = place.contains("plate/model_instance") && before.items.len() < listed;
            if above_list || stale || place.contains("object/metadata[module]") || volatile.iter().any(|volatile| place.contains(volatile)) {
                continue;
            }
            note(differences, format!("markup lost: {entry} {}", generic_place(place)));
        }
    }
}

fn generic_place(place: &str) -> String {
    let mut text = String::new();
    for letter in place.chars() {
        if letter.is_ascii_digit() {
            if !text.ends_with('#') {
                text.push('#');
            }
        } else {
            text.push(letter);
        }
    }
    text
}

fn round_trip(bench: &mut Bench) -> Result<Outcome, String> {
    let target = bench.folder.join("round-trip.3mf");
    let expected = bench.opened_view()?;
    let opened = bench.opened()?;
    library::save(&opened.document, opened, &target)?;
    let again = library::open(&target)?;
    let mut differences = Differences::new();
    documents(&opened.document, &again.document, &mut differences);
    crate::units::check(&opened.document, "after opening", &mut differences);
    merge(&mut differences, "view: ", view::compare(&expected, &bench.reader.view(&again.document), Aspects { values: true, ..LOOSE }));
    let bare = bench.folder.join("no-source.3mf");
    let opened = bench.opened()?;
    library::write(&opened.document, None, &opened.carried, &bare).map_err(|error| format!("without source: {error}"))?;
    let again = library::open(&bare).map_err(|error| format!("without source: {error}"))?;
    merge(&mut differences, "without source: ", view::compare(&expected, &bench.reader.view(&again.document), Aspects { values: true, ..LOOSE }));
    Ok(Outcome::Checked(differences))
}

fn objects(first: &Object, second: &Object, differences: &mut Differences) {
    let mut check = |same: bool, kind: &str| {
        if !same {
            note(differences, format!("object {kind}"));
        }
    };
    check(first.name == second.name, "name");
    check(first.color == second.color, "color");
    check(first.overrides == second.overrides, "overrides");
    check(first.source == second.source, "source");
    check(first.parts.len() == second.parts.len(), "part count");
    for (first, second) in first.parts.iter().zip(&second.parts) {
        check(first.id == second.id, "part id");
        check(first.name == second.name, "part name");
        check(first.kind == second.kind, "part kind");
        check(first.mesh == second.mesh, "part mesh");
        check(first.paint == second.paint, "part paint");
        check(first.transform == second.transform, "part transform");
        check(first.color == second.color, "part color");
        check(first.overrides == second.overrides, "part overrides");
        check(first.source == second.source, "part source");
    }
}

fn plates(first: &Plate, second: &Plate, differences: &mut Differences) {
    let mut check = |same: bool, kind: &str| {
        if !same {
            note(differences, format!("plate {kind}"));
        }
    };
    check(first.id == second.id, "id");
    check(first.label == second.label, "label");
    check(first.machine == second.machine, "machine");
    check(first.settings.printer == second.settings.printer, "printer");
    check(first.settings.process == second.settings.process, "process");
    check(first.settings.plate_type == second.settings.plate_type, "type");
    check(first.settings.palette == second.settings.palette, "palette");
    check(first.settings.purge == second.settings.purge, "purge");
    check(first.placements.len() == second.placements.len(), "piece count");
    for (first, second) in first.placements.iter().zip(&second.placements) {
        check(first.id == second.id, "piece id");
        check(first.object == second.object, "piece object");
        check(first.transform == second.transform, "piece transform");
        check(first.transform == second.transform || view::close(&first.transform.0, &second.transform.0), "piece transform beyond rounding");
        check(first.printable == second.printable, "piece printable");
        check(first.color_map == second.color_map, "piece color map");
    }
}

pub fn documents(first: &Document, second: &Document, differences: &mut Differences) {
    let mut first = first.clone();
    first.plates.iter_mut().zip(&second.plates).for_each(|(plate, other)| plate.copied_from.clone_from(&other.copied_from));
    let first = &first;
    if first == second {
        return;
    }
    let mut found = Differences::new();
    let mut check = |same: bool, kind: &str| {
        if !same {
            note(&mut found, kind);
        }
    };
    check(first.id == second.id, "id");
    check(first.objects.keys().eq(second.objects.keys()), "object ids");
    check(first.profiles == second.profiles, "profiles");
    check(first.plates.len() == second.plates.len(), "plate count");
    check(first.unplaced.iter().map(|piece| (&piece.id, &piece.object, &piece.color_map)).eq(second.unplaced.iter().map(|piece| (&piece.id, &piece.object, &piece.color_map))), "unplaced pieces");
    check(first.detached == second.detached, "detached plates");
    check(first.shelf == second.shelf, "shelf");
    check(first.plates.iter().map(|plate| &plate.reserved_slots).eq(second.plates.iter().map(|plate| &plate.reserved_slots)), "reserved slots");
    check(first.objects.values().map(|object| &object.reserved_colors).eq(second.objects.values().map(|object| &object.reserved_colors)), "reserved colors");
    check(first.units == second.units, "units");
    for (id, object) in &first.objects {
        if let Some(other) = second.objects.get(id) {
            objects(object, other, &mut found);
        }
    }
    for (first, second) in first.plates.iter().zip(&second.plates) {
        plates(first, second, &mut found);
    }
    if found.is_empty() && first.unplaced == second.unplaced {
        note(&mut found, "other field");
    }
    merge(differences, "document: ", found);
}

fn without_units(mut differences: Differences, facts: &Facts) -> Differences {
    if facts.unit != "millimeter" {
        differences.retain(|kind, _| !kind.ends_with("geometry"));
    }
    differences
}

fn copies(original: &View, saved: &View, differences: &mut Differences) {
    let mut known: BTreeMap<&str, BTreeSet<Vec<&String>>> = BTreeMap::new();
    for piece in original.pieces() {
        known.entry(&piece.name).or_default().insert(piece.attachments.keys().collect());
    }
    for piece in saved.pieces() {
        if let Some(expected) = known.get(piece.name.as_str())
            && !expected.contains(&piece.attachments.keys().collect::<Vec<_>>())
        {
            note(differences, "a copy lost or gained layer heights, ranges, ears, cuts or blocks");
        }
    }
    let names = |plate: &view::PlateView| {
        let mut names: Vec<String> = plate.pieces.iter().map(|piece| piece.name.clone()).collect();
        names.sort();
        names
    };
    for twin in saved.plates.iter().filter(|plate| plate.label == "Twin") {
        let sources: Vec<_> = original.plates.iter().filter(|plate| names(plate) == names(twin)).collect();
        if !sources.is_empty() && sources.iter().all(|source| source.changes.len() != twin.changes.len()) {
            note(differences, "a copied plate has other pauses or color changes than its source");
        }
    }
}

fn compare_files(first: &View, second: &View, aspects: Aspects) -> Differences {
    if first.unknown_places + second.unknown_places > 0 { view::compare(&first.pooled(), &second.pooled(), aspects) } else { view::compare(first, second, aspects) }
}

fn private_data(project: &[u8], differences: &mut Differences) {
    fn search(value: &Value, differences: &mut Differences) {
        match value {
            Value::Object(fields) => fields.iter().for_each(|(key, value)| {
                if view::is_private(key) {
                    note(differences, format!("project.json holds {key}"));
                }
                search(value, differences);
            }),
            Value::Array(values) => values.iter().for_each(|value| search(value, differences)),
            _ => {}
        }
    }
    search(&serde_json::from_slice(project).unwrap_or(Value::Null), differences);
}

fn edit(bench: &mut Bench, name: &str) -> Result<Outcome, String> {
    let choice = bench.path.as_os_str().len();
    let attempt = match edits::attempt(name, bench.opened()?.document.clone(), choice) {
        Err(reason) if reason.contains("UnknownSetting") => return Ok(Outcome::Skipped("no such setting")),
        attempt => attempt?,
    };
    let mut edited = match attempt {
        Attempt::Done(edited) => edited,
        Attempt::NotPossible(reason) => return Ok(Outcome::Skipped(reason)),
    };
    let mut differences = Differences::new();
    let document = edited.editor.document().clone();
    let (before, after) = (bench.reader.view(&edited.before), bench.reader.view(&document));
    let mut same = 0;
    for (plate, old) in edited.before.plates.iter().zip(&before.plates) {
        let Some(position) = document.plates.iter().position(|other| other.id == plate.id) else {
            note(&mut differences, "plate disappeared");
            continue;
        };
        let new = &after.plates[position];
        if edited.touched.contains(&plate.id) {
            same += usize::from(old == new);
        } else if old != new {
            note(&mut differences, "independence: another plate changed in memory");
        }
    }
    if same > 0 || document == edited.before {
        note(&mut differences, "the edit had no effect");
    }
    while edited.editor.document() != &edited.before {
        if edited.editor.undo(Origin::Person).is_err() {
            note(&mut differences, "undo does not restore the document");
            break;
        }
    }
    let target = bench.folder.join("edited.3mf");
    let opened = bench.opened()?;
    if let Err(reason) = library::save(&document, opened, &target) {
        if reason.contains("TooManyFilaments") {
            return Ok(Outcome::Skipped("more than 32 filaments"));
        }
        note(&mut differences, reason);
        return Ok(Outcome::Checked(differences));
    }
    let saved = Facts::read(&target)?;
    let saved_view = View::of(&saved);
    let unknown = bench.original.as_ref().is_ok_and(|facts| facts.bed().is_none());
    let mut expected = after.clone();
    expected.unknown_places += usize::from(unknown);
    merge(&mut differences, "file: ", without_units(compare_files(&expected, &saved_view, LOOSE), &saved));

    let again = library::open(&target)?;
    if !again.has_project {
        note(&mut differences, "our data was not found after saving");
    }
    private_data(&Package::read(&target).and_then(|package| package.bytes(PROJECT_ENTRY)).unwrap_or_default(), &mut differences);
    crate::units::check(&document, "after the edit", &mut differences);
    crate::units::check(&again.document, "after an edited save", &mut differences);
    crate::units::check_reports(&document, &again.document, &again.notices, "after an edited save", &mut differences);
    let mut changed = Differences::new();
    documents(&document, &again.document, &mut changed);
    changed.retain(|kind, _| !kind.ends_with(" source"));
    merge(&mut differences, "", changed);
    let again_view = bench.reader.view(&again.document);
    merge(&mut differences, "reopened: ", view::compare(&after, &again_view, Aspects { values: true, ..LOOSE }));
    for ((plate, first), second) in document.plates.iter().zip(&after.plates).zip(&again_view.plates) {
        if (&first.values, &first.palette) != (&second.values, &second.palette) {
            let whose = if edited.touched.contains(&plate.id) { "edited" } else { "other" };
            note(&mut differences, format!("reopened: settings or colors of the {whose} plate changed"));
            for kind in view::value_differences("setting", &first.values, &second.values) {
                let kind = if kind.contains(": slot ") { "slot setting".to_owned() } else { generic_place(&kind) };
                note(&mut differences, format!("reopened: {whose} plate {kind}"));
            }
        }
    }
    let original = bench.original.as_ref().map_err(Clone::clone)?;
    let original_view = View::of(original);
    let mut attachments: Vec<_> = original_view.pieces().flat_map(|piece| piece.attachments.keys().map(|key| (&piece.name, key))).collect();
    for piece in saved_view.pieces() {
        for key in piece.attachments.keys() {
            if let Some(position) = attachments.iter().position(|(name, other)| **name == piece.name && *other == key) {
                attachments.swap_remove(position);
            }
        }
    }
    for (_, key) in attachments {
        note(&mut differences, format!("attachment lost: {}", generic_place(key)));
    }
    copies(&original_view, &saved_view, &mut differences);
    if name == "rename" {
        merge(&mut differences, "file: ", {
            let mut renamed = View::of(original);
            for (plate, other) in renamed.plates.iter_mut().zip(&saved_view.plates) {
                plate.label.clone_from(&other.label);
            }
            compare_files(&renamed, &saved_view, Aspects { attachments: true, ..LOOSE })
        });
        let marked = only_marked(original, &saved);
        let is_renamed = original.repeated.values().any(|copies| copies.len() > 1);
        compare_entries(original, &saved, &mut differences, |entry| {
            ours(entry) || OWNED.contains(&entry) || marked && entry == original.root || is_renamed && (entry == original.root || entry.ends_with(".model.rels"))
        });
        let mut replaced = vec!["[plater_name]"];
        replaced.extend(marked.then_some("metadata[Application]"));
        replaced.extend(is_renamed.then_some(":path"));
        inventory(original, &saved, &mut differences, &replaced);
        project_values(original, &saved, &mut differences);
    } else {
        const VOLATILE: [&str; 18] = [
            "@id", "[plater_name]", "[extruder]", "object_id", "objectid", "instance_id", "identify_id", "filament_maps", "filament_volume_maps", "transform", "@offset", "_file]", "plater_id",
            "UUID", "print_sequence", "[bed_type]", "_filament", ":path",
        ];
        compare_entries(original, &saved, &mut differences, |entry| {
            ours(entry) || old_slice(entry) || OWNED.contains(&entry) || entry.starts_with("3D/") || entry.starts_with("Metadata/") && saved.entries.contains_key(entry)
        });
        let foreign = matches!(crate::harness::family(&original.application), "other" | "unknown");
        let replaced: Vec<&str> = VOLATILE.into_iter().chain(foreign.then_some("metadata[Application]")).collect();
        inventory(original, &saved, &mut differences, &replaced);
        for key in original.project.keys().filter(|key| !saved.project.contains_key(*key)) {
            note(&mut differences, format!("project setting lost: {key}"));
        }
    }
    Ok(Outcome::Checked(differences))
}

fn mark(value: &mut Value, places: &[&str]) -> Vec<String> {
    let mut marked = Vec::new();
    for place in places {
        let Some(target) = value.pointer_mut(place) else { continue };
        let first = target.as_object().and_then(|fields| fields.keys().next().cloned());
        let mut place = (*place).to_owned();
        let target = match first {
            Some(first) if place == "/profiles" => {
                place = format!("/profiles/{}", first.replace('/', "~1"));
                target.get_mut(&first)
            }
            _ => Some(target),
        };
        if let Some(Value::Object(fields)) = target {
            fields.insert("future_field".to_owned(), json!({"kept": [1, "two", null], "place": place}));
            marked.push(place);
        }
    }
    marked
}

fn survivors(value: &Value, found: &mut BTreeSet<String>) {
    match value {
        Value::Object(fields) => {
            if let Some(mark) = fields.get("future_field")
                && let Some(place) = mark["place"].as_str()
                && mark["kept"] == json!([1, "two", null])
            {
                found.insert(place.to_owned());
            }
            fields.values().for_each(|value| survivors(value, found));
        }
        Value::Array(values) => values.iter().for_each(|value| survivors(value, found)),
        _ => {}
    }
}

fn edited_save(path: &Path, target: &Path, edit: &str) -> Result<Option<Vec<u8>>, String> {
    let opened = library::open(path)?;
    let edited = match edits::attempt(edit, opened.document.clone(), 0) {
        Ok(Attempt::Done(edited)) => edited,
        Ok(Attempt::NotPossible(_)) => return Ok(None),
        Err(reason) if reason.contains("UnknownSetting") => return Ok(None),
        Err(reason) => return Err(reason),
    };
    library::save(edited.editor.document(), &opened, target)?;
    Package::read(target).and_then(|package| package.bytes(PROJECT_ENTRY)).map(Some).map_err(|error| format!("project entry after saving: {}", variant(&error)))
}

fn future_data(bench: &mut Bench) -> Result<Outcome, String> {
    let (ours, target) = (bench.folder.join("ours.3mf"), bench.folder.join("future.3mf"));
    if edited_save(&bench.path, &ours, "rename")?.is_none() {
        return Ok(Outcome::Skipped("no pieces"));
    }
    let package = Package::read(&ours).map_err(|error| variant(&error))?;
    let project = package.bytes(PROJECT_ENTRY).map_err(|error| format!("project entry: {}", variant(&error)))?;
    let project: Value = serde_json::from_slice(&project).map_err(|_| "project entry is not json")?;
    let mut differences = Differences::new();
    let store = |value: &Value| -> Result<Vec<u8>, String> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
        let mut package = package.clone();
        package.set(PROJECT_ENTRY, bytes.clone());
        package.write(&ours).map_err(|error| variant(&error))?;
        Ok(bytes)
    };
    let mut newer_minor = project.clone();
    newer_minor["version"]["minor"] = json!(77);
    let places = [
        "", "/version", "/objects/0", "/objects/0/parts/0", "/profiles", "/plates/0", "/plates/0/settings", "/plates/0/settings/process", "/plates/0/settings/palette/0", "/plates/0/settings/purge",
        "/plates/0/placements/0", "/written",
    ];
    let marked = mark(&mut newer_minor, &places);
    store(&newer_minor)?;
    for edit in ["rename", "settings"] {
        let Some(saved) = edited_save(&ours, &target, edit)? else { return Ok(Outcome::Skipped("no pieces")) };
        let mut found = BTreeSet::new();
        survivors(&serde_json::from_slice(&saved).map_err(|_| "saved project is not json")?, &mut found);
        for place in marked.iter().filter(|place| !found.contains(*place)) {
            let place = if place.starts_with("/profiles") { "/profiles/*" } else { place };
            note(&mut differences, format!("unknown field lost after {edit}: {place}/"));
        }
    }
    let mut newer_major = project;
    newer_major["version"]["major"] = json!(99);
    mark(&mut newer_major, &places);
    newer_major["plates"] = json!({"another": "shape"});
    let bytes = store(&newer_major)?;
    match edited_save(&ours, &target, "rename")? {
        Some(saved) if saved == bytes => {}
        _ => note(&mut differences, "project of a newer major version was not kept"),
    }
    Ok(Outcome::Checked(differences))
}

fn stage(name: &str) {
    println!("{}", json!({"stage": name}));
}

pub fn pipeline(path: &Path, folder: &Path) -> Result<(), String> {
    stage("load");
    let opened = library::open(path)?;
    let target = folder.join("hostile-out.3mf");
    stage("save");
    library::save(&opened.document, &opened, &target)?;
    stage("load again");
    library::open(&target).map_err(|error| format!("saved file does not open: {error}"))?;
    for name in ["duplicate-recolor", "merge-colors", "move-piece"] {
        stage(name);
        if let Ok(Attempt::Done(edited)) = edits::attempt(name, opened.document.clone(), 0) {
            stage(&format!("save after {name}"));
            library::save(edited.editor.document(), &opened, &target)?;
        }
    }
    Ok(())
}

fn hostile(bench: &mut Bench, case: &str) -> Result<Outcome, String> {
    let (kind, seed) = case.split_once(':').ok_or("bad case")?;
    let bytes = std::fs::read(&bench.path).map_err(|error| error.kind().to_string())?;
    let (contents, _) = crate::container::Container::read(bytes)?.contents()?;
    let mutated = mutate::apply(kind, contents.into_iter().collect(), seed.parse().map_err(|_| "bad seed")?);
    let path = bench.folder.join("hostile.3mf");
    std::fs::write(&path, &mutated).map_err(|error| error.kind().to_string())?;
    drop(mutated);
    let _ = Package::read_with_limits(&path, &Limits::default());
    match pipeline(&path, &bench.folder) {
        Err(reason) if reason.starts_with("saved file does not open") => Err(reason),
        Err(reason) => Ok(Outcome::Refused(reason)),
        Ok(()) => Ok(Outcome::Checked(Differences::new())),
    }
}

pub const CHECKS: [&str; 15] = [
    "container",
    "codec",
    "load",
    "untouched",
    "round-trip",
    "future-data",
    "edit/rename",
    "edit/settings",
    "edit/recolor",
    "edit/duplicate-recolor",
    "edit/merge-colors",
    "edit/move-piece",
    "edit/retarget",
    "edit/unit",
    "units-elsewhere",
];

pub const RULES: [(&str, &[&str]); 5] = [
    ("rule-untouched-save", &["container", "untouched"]),
    ("rule-round-trip", &["load", "round-trip", "edit/unit", "units-elsewhere"]),
    ("rule-nothing-lost", &["future-data", "edit/rename"]),
    ("rule-paint", &["codec", "edit/recolor", "edit/duplicate-recolor", "edit/merge-colors"]),
    ("rule-independence", &["edit/settings", "edit/recolor", "edit/duplicate-recolor", "edit/merge-colors", "edit/move-piece", "edit/retarget"]),
];

fn dispatch(bench: &mut Bench, check: &str) -> Result<Outcome, String> {
    match check {
        "container" => container(bench),
        "codec" => codec(bench),
        "load" => load(bench),
        "untouched" => untouched(bench),
        "round-trip" => round_trip(bench),
        "future-data" => future_data(bench),
        "units-elsewhere" => units_elsewhere(bench),
        _ => match check.split_once('/') {
            Some(("edit", name)) => edit(bench, name),
            Some(("hostile", case)) => hostile(bench, case),
            _ => Err("unknown check".to_owned()),
        },
    }
}

pub fn peak_memory() -> u64 {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|text| text.lines().find_map(|line| line.strip_prefix("VmHWM:")?.trim().trim_end_matches(" kB").parse::<u64>().ok()))
        .unwrap_or(0)
        / 1024
}

pub fn report(check: &str, outcome: Result<Outcome, String>, started: Instant) {
    let (outcome, kinds): (&str, BTreeMap<String, usize>) = match outcome {
        Ok(Outcome::Checked(differences)) if differences.is_empty() => ("ok", differences),
        Ok(Outcome::Checked(differences)) => ("failed", differences),
        Ok(Outcome::Refused(reason)) => ("refused", BTreeMap::from([(reason, 1)])),
        Ok(Outcome::Skipped(reason)) => ("skipped", BTreeMap::from([(reason.to_owned(), 1)])),
        Err(reason) => ("error", BTreeMap::from([(reason, 1)])),
    };
    println!("{}", json!({"check": check, "outcome": outcome, "kinds": kinds, "seconds": started.elapsed().as_secs_f64(), "memory": peak_memory()}));
}

pub fn worker(checks: &str, path: &Path, folder: &Path) {
    println!("{}", json!({"start": checks.split(',').next()}));
    let original = if checks.starts_with("hostile/") { Err("not read".to_owned()) } else { Facts::read(path) };
    println!("{}", json!({"application": original.as_ref().map_or("", |facts| facts.application.as_str())}));
    let mut bench = Bench { path: path.to_owned(), folder: folder.to_owned(), original, opened: None, reader: Reader::default() };
    for check in checks.split(',') {
        println!("{}", json!({"start": check}));
        let started = Instant::now();
        let outcome = dispatch(&mut bench, check);
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let _ = std::fs::remove_file(entry.path());
        }
        report(check, outcome, started);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generate;

    fn run(recipe: &str, checks: &[&str]) {
        let folder = std::env::temp_dir().join(format!("slicer-corpus-{}-{recipe}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let path = folder.join("input.3mf");
        std::fs::write(&path, generate::build(recipe).unwrap().file()).unwrap();
        let mut bench = Bench { original: Facts::read(&path), path, folder: folder.clone(), opened: None, reader: Reader::default() };
        let mut problems = Vec::new();
        for check in checks {
            match dispatch(&mut bench, check) {
                Ok(Outcome::Checked(differences)) if differences.is_empty() => {}
                Ok(Outcome::Skipped(_)) => {}
                Ok(Outcome::Checked(differences)) => problems.push(format!("{check}: {differences:?}")),
                Ok(Outcome::Refused(reason)) | Err(reason) => problems.push(format!("{check}: {reason}")),
            }
        }
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(problems.is_empty(), "{recipe}: {problems:#?}");
    }

    const CLEAN: [&str; 13] = [
        "container", "codec", "load", "untouched", "round-trip", "edit/rename", "edit/settings", "edit/recolor", "edit/duplicate-recolor", "edit/merge-colors", "edit/move-piece", "edit/unit", "units-elsewhere",
    ];

    #[test]
    fn painted_plates_keep_every_rule() {
        run("painted", &CLEAN);
    }

    #[test]
    fn one_object_on_two_plates_keeps_every_rule() {
        run("object-on-two-plates", &CLEAN);
    }

    #[test]
    fn unknown_content_keeps_every_rule() {
        run("unknown-markup", &CLEAN);
    }

    #[test]
    fn layer_changes_keep_every_rule() {
        run("layer-changes", &CLEAN);
        run("layer-ranges", &CLEAN);
    }

    #[test]
    fn a_checker_that_finds_nothing_is_broken() {
        let read = |recipe: &str| View::of(&Facts::from_bytes(generate::build(recipe).unwrap().file()).unwrap());
        let painted = read("painted");
        let mut recolored = painted.clone();
        recolored.plates[1].pieces[0].parts[0].paint[0].push('x');
        recolored.plates[0].label.push('x');
        let found = view::compare(&painted, &recolored, LOOSE);
        assert_eq!(found.keys().collect::<Vec<_>>(), ["color paint", "plate label"]);
    }
}
