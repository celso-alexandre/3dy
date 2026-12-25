use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::{Value, json};
use slicer_editor::{Command, Item};
use slicer_import::{PictureProblem, PictureSource, ProjectProblem, ProjectReport, picture_source, Layer, PaintFrom, ReplaceProblem, ReplaceReport, Replaced, Replacing, SizeFrom, SizeRule, replace_part, replace_piece};
use slicer_model::{ObjectId, PlateId};

use super::compile::Compiler;
use super::cut::Made;
use super::files::Loaded;
use super::text;
use crate::answer::{Answer, fields};
use crate::messages::slot_number;
use crate::text::fail;

const MOST_PIECES_SHOWN: usize = 12;
const MOST_LOST_SHOWN: usize = 8;

fn rounded(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

pub fn described(report: &ReplaceReport, piece: &str) -> Value {
    let size = |size: [f64; 3]| json!(size.map(rounded));
    let list = |names: &[String]| if names.is_empty() { Value::Null } else { json!(names) };
    let lost = report.lost.iter().take(MOST_LOST_SHOWN).map(|lost| {
        let layer = match lost.layer {
            Layer::Color => "color",
            Layer::Support => "support",
            Layer::Seam => "seam",
            Layer::Fuzzy => "fuzzy",
            Layer::Finished => "finished",
        };
        json!({"what": layer, "color": lost.color.0, "mm2": rounded(lost.area), "at_mm": lost.center.map(rounded)})
    });
    let lost: Vec<Value> = lost.collect();
    let rule = match report.size_rule {
        SizeRule::KeptSize => "kept the person's size",
        SizeRule::NewSize => "size of the new file",
        SizeRule::SameScale => "same scale as before",
    };
    let says_paint = report.paint == PaintFrom::Old && report.is_matched;
    fields([
        ("piece", json!(piece)),
        ("same_shape", if report.is_same_shape { json!(true) } else { Value::Null }),
        ("different_shape", if report.is_matched { Value::Null } else { json!("paint was not carried over and it stands as in its file; look at it with view") }),
        ("size", json!(rule)),
        ("size_before_mm", size(report.size_before)),
        ("size_now_mm", size(report.size_after)),
        ("paint_kept", if says_paint { json!(format!("{:.0}%", report.paint_kept * 100.0)) } else { Value::Null }),
        ("paint_lost", json!(lost)),
        ("more_lost", if report.lost_places > lost.len() { json!(report.lost_places - lost.len()) } else { Value::Null }),
        ("unpainted_new_surface_mm2", if says_paint && report.new_surface >= 1.0 { json!(rounded(report.new_surface)) } else { Value::Null }),
        ("printed_with_roll", if report.colors_placed.is_empty() { Value::Null } else { json!(report.colors_placed.iter().map(|(color, slot)| json!({"model_color": color.0, "roll": slot_number(*slot)})).collect::<Vec<_>>()) }),
        ("parts_added", list(&report.parts_added)),
        ("parts_removed", list(&report.parts_removed)),
        ("holes_and_areas_lost", list(&report.helpers_left_out)),
        ("colors_lost", if report.colors_left_out > 0 { json!(report.colors_left_out) } else { Value::Null }),
        ("settings_lost", list(&report.settings_left_out)),
    ])
}

fn refused(problem: &ReplaceProblem, name: &str) -> Answer {
    match problem {
        ReplaceProblem::NoSuchPiece | ReplaceProblem::NoSuchPart => fail!("not_found.item", item = name),
        ReplaceProblem::NotOnAPlate => fail!("replace.not_placed", piece = name),
        ReplaceProblem::NoShape => fail!("replace.no_shape"),
        ReplaceProblem::SeveralModels(models) => {
            let names: Vec<Value> = models.iter().enumerate().map(|(index, (_, name))| json!({"model": index + 1, "name": name})).collect();
            fail!("replace.several").with("models", names).with("next", "repeat with model")
        }
        ReplaceProblem::TooManyColors => fail!("replace.colors"),
        ReplaceProblem::NothingNew => fail!("replace.same"),
    }
}

fn chosen(document: &slicer_model::Document, wanted: Option<&Value>, replacing: &Replacing, run: impl Fn(Option<&ObjectId>, &Replacing) -> Result<Replaced, ReplaceProblem>) -> Result<(Replaced, Option<ObjectId>), ReplaceProblem> {
    let first = run(None, replacing).map(|replaced| (replaced, None));
    let (Some(wanted), Err(ReplaceProblem::SeveralModels(models))) = (wanted.and_then(Value::as_u64), &first) else { return first };
    let model = usize::try_from(wanted).ok().and_then(|wanted| models.get(wanted.checked_sub(1)?)).map(|(id, _)| id.clone());
    match model.filter(|model| document.objects.contains_key(model)) {
        Some(model) => run(Some(&model), replacing).map(|replaced| (replaced, Some(model))),
        None => first,
    }
}

fn wish(operation: &Value) -> Replacing {
    Replacing {
        paint: if text(operation, "paint") == Some("new") { PaintFrom::New } else { PaintFrom::Old },
        size: match text(operation, "size") {
            Some("old") => SizeFrom::Old,
            Some("new") => SizeFrom::New,
            Some("scale") => SizeFrom::SameScale,
            _ => SizeFrom::Automatic,
        },
    }
}

impl Compiler<'_> {
    pub fn replace(&mut self, operation: &Value, loaded: &Arc<Loaded>, path: PathBuf) -> Result<(), Answer> {
        let name = text(operation, "piece").unwrap_or_default().to_owned();
        if loaded.picture.is_some() {
            return self.replace_picture(operation, &name, loaded, &path);
        }
        if name == "all" {
            return self.replace_project(operation, None, loaded);
        }
        let (object, part) = match self.find(&name)? {
            Item::Plate(plate) => return self.replace_project(operation, Some(plate), loaded),
            Item::Part(object, part) => (object, Some(part)),
            _ => (self.one_object(&name)?, None),
        };
        let (whole, stamp) = (part.is_none().then(|| object.clone()), loaded.stamp);
        let made = self.made.get(&self.operation).cloned();
        let Some(Made::Replace(replaced)) = made.as_deref() else {
            let (document, other) = (self.state()?.document.clone(), Arc::clone(loaded));
            let (replacing, wanted) = (wish(operation), operation.get("model").cloned());
            self.unmade = Some(Box::new(move || {
                let new = other.as_written.as_ref().unwrap_or(&other.document);
                Made::Replace(chosen(new, wanted.as_ref(), &replacing, |model, replacing| match &part {
                    Some(part) => replace_part(&document, &object, part, new, model, replacing),
                    None => replace_piece(&document, &object, new, model, replacing),
                }))
            }));
            return Err(fail!("replace.no_shape"));
        };
        let (replaced, model) = replaced.as_ref().map_err(|problem| refused(problem, &name).with("op", self.operation))?;
        if let Some(object) = whole {
            self.models.push(crate::changed::NewModel { path, stamp, object: Some(object), model: model.clone(), names: Vec::new() });
        }
        let mut told = described(&replaced.report, &name);
        let is_painted = |object: &slicer_model::Object| object.parts.iter().any(|part| !part.paint.color.is_empty());
        if replaced.report.paint == PaintFrom::Old && loaded.document.objects.values().any(is_painted) {
            told["new_file_has_its_own_paint"] = json!("not used; undo and repeat with paint: new if the person wants it");
        }
        self.replaced.push(told);
        self.push_made(replaced.commands.clone());
        Ok(())
    }

    fn push_made(&mut self, commands: Vec<Command>) {
        super::cut::own_names(commands, self.operation).into_iter().for_each(|command| self.push(command));
    }

    fn replace_project(&mut self, operation: &Value, plate: Option<PlateId>, loaded: &Arc<Loaded>) -> Result<(), Answer> {
        let made = self.made.get(&self.operation).cloned();
        let Some(Made::Project(replaced)) = made.as_deref() else {
            let (document, other) = (self.state()?.document.clone(), Arc::clone(loaded));
            let (replacing, machines) = (wish(operation), self.machines.to_vec());
            self.unmade = Some(Box::new(move || {
                let new = other.as_written.as_ref().unwrap_or(&other.document);
                let machine = document.plates.iter().find_map(|plate| plate.machine.as_ref());
                let target = crate::profiles::printer_catalog().ok().zip(machine).and_then(|(catalog, machine)| catalog.target(machine));
                Made::Project(slicer_import::replace_project(&document, plate.as_ref(), new, &replacing, target, &machines))
            }));
            return Err(fail!("replace.no_shape"));
        };
        let replaced = replaced.as_ref().map_err(|problem| {
            let answer = match problem {
                ProjectProblem::NoSuchPlate => fail!("replace.no_plate"),
                ProjectProblem::NoShape => fail!("replace.no_shape"),
                ProjectProblem::NothingAlike => fail!("replace.nothing_alike").with("next", "replace one piece by name, or import"),
            };
            answer.with("op", self.operation)
        })?;
        if replaced.steps.is_empty() {
            return Err(fail!("replace.same").with("op", self.operation));
        }
        let told = self.described_project(&replaced.report);
        self.replaced.push(told);
        for (step, commands) in replaced.steps.iter().enumerate() {
            super::cut::own_names(commands.clone(), format!("{}, step {step}", self.operation)).into_iter().for_each(|command| self.push(command));
        }
        Ok(())
    }

    fn described_project(&mut self, report: &ProjectReport) -> Value {
        let aliases = &mut self.tab.aliases;
        let swapped: Vec<Value> = report.swapped.iter().take(MOST_PIECES_SHOWN).map(|swapped| {
            let mut told = described(&swapped.report, &aliases.object(&swapped.object));
            told["name"] = json!(swapped.name);
            if swapped.copies != swapped.copies_in_file {
                told["copies"] = json!(format!("{} stay; the file has {}", swapped.copies, swapped.copies_in_file));
            }
            told
        }).collect();
        let gone: Vec<Value> = report.gone.iter().map(|gone| json!({"piece": aliases.object(&gone.object), "name": gone.name, "copies": gone.copies})).collect();
        let settings: Vec<Value> = report.settings_left.iter().map(|(plate, keys)| json!({"plate": aliases.plate(plate), "keys": keys})).collect();
        let list = |names: Vec<&String>| if names.is_empty() { Value::Null } else { json!(names) };
        fields([
            ("pieces", json!(swapped)),
            ("more_pieces", if report.swapped.len() > MOST_PIECES_SHOWN { json!(report.swapped.len() - MOST_PIECES_SHOWN) } else { Value::Null }),
            ("unchanged", json!(report.unchanged.len())),
            ("added", list(report.added.iter().map(|(_, name)| name).collect())),
            ("not_in_the_new_file_but_kept", json!(gone)),
            ("could_not_replace", list(report.failed.iter().map(|(_, name, _)| name).collect())),
            ("could_not_add", list(report.not_added.iter().map(|(_, name, _)| name).collect())),
            ("settings_that_differ_in_the_file", json!(settings)),
        ])
    }

    fn replace_picture(&mut self, operation: &Value, name: &str, loaded: &Arc<Loaded>, path: &Path) -> Result<(), Answer> {
        let (object, only) = match self.find(name)? {
            Item::Part(object, part) => (object, Some(part)),
            _ => (self.one_object(name)?, None),
        };
        let state = self.state()?;
        let known = match picture_source(&state.document, &object) {
            PictureSource::Kept(known) => known.into_iter().filter(|known| only.as_ref().is_none_or(|part| *part == known.part)).collect(),
            PictureSource::NotKnown => Vec::new(),
        };
        let wanted = operation.get("model").and_then(Value::as_u64).and_then(|wanted| usize::try_from(wanted).ok());
        let picture = match (&known[..], wanted) {
            ([], _) => return Err(fail!("replace.no_picture").with("next", "ask for the model file with its picture, then replace the piece with it and paint: new").with("op", self.operation)),
            ([only], None) => only,
            (_, Some(wanted)) if (1..=known.len()).contains(&wanted) => &known[wanted - 1],
            _ => {
                let names: Vec<Value> = known.iter().enumerate().map(|(index, own)| json!({"model": index + 1, "name": own.name, "size": [own.width, own.height]})).collect();
                return Err(fail!("replace.several_pictures").with("pictures", names).with("next", "repeat with model").with("op", self.operation));
            }
        };
        let made = self.made.get(&self.operation).cloned();
        let Some(Made::Picture(replaced)) = made.as_deref() else {
            let machine = state.document.plates.iter().filter(|plate| plate.placements.iter().any(|own| own.object == object)).find_map(|plate| plate.machine.clone());
            let places = machine.and_then(|machine| self.machines.iter().find(|own| own.id == machine)).map(|machine| machine.places.len());
            let (document, loaded, picture, file) = (state.document.clone(), Arc::clone(loaded), picture.clone(), crate::folders::shown(path));
            self.unmade = Some(Box::new(move || {
                let bytes = loaded.picture.as_deref().unwrap_or_default();
                Made::Picture(slicer_import::replace_picture(&document, &object, &picture.part, picture.index, &file, bytes, places))
            }));
            return Err(fail!("replace.no_picture"));
        };
        let replaced = replaced.as_ref().map_err(|problem| {
            let answer = match problem {
                PictureProblem::NoSuchPiece => fail!("not_found.item", item = name),
                PictureProblem::NotKnown => fail!("replace.no_picture"),
                PictureProblem::NotAPicture => fail!("replace.not_a_picture"),
                PictureProblem::NothingNew => fail!("replace.same"),
                PictureProblem::TooManyColors => fail!("replace.colors"),
            };
            answer.with("op", self.operation)
        })?;
        let report = &replaced.report;
        self.replaced.push(fields([
            ("piece", json!(name)),
            ("picture", json!(picture.name)),
            ("painted_mm2", json!(rounded(report.area))),
            ("finished_paint_kept_mm2", if report.protected_area > 0.0 { json!(rounded(report.protected_area)) } else { Value::Null }),
            ("colors", json!(report.colors.iter().map(|color| super::settings::color_text(*color)).collect::<Vec<_>>())),
            ("colors_added", if report.colors_added > 0 { json!(report.colors_added) } else { Value::Null }),
            ("stretched", if report.has_other_shape { json!("the new picture has other proportions") } else { Value::Null }),
        ]));
        self.push_made(replaced.commands.clone());
        Ok(())
    }
}
