use std::path::Path;

use slicer_editor::Editor;
use slicer_model::Document;
use slicer_package::Package;
use slicer_project::{Carried, Notice};
use slicer_threemf::Source;

use crate::checks::variant;

pub struct Opened {
    pub document: Document,
    pub source: Source,
    pub carried: Carried,
    pub has_project: bool,
    pub notices: Vec<Notice>,
}

pub fn open(path: &Path) -> Result<Opened, String> {
    let package = Package::read(path).map_err(|error| format!("package: {}", variant(&error)))?;
    let loaded = slicer_threemf::load(package).map_err(|error| format!("load: {}", variant(&error)))?;
    let mut source = loaded.source;
    let (document, carried, notices, has_project) = match loaded.project {
        Some(project) => {
            let reconciled = slicer_project::reconcile(loaded.document, &project, &loaded.evidence);
            (reconciled.document, reconciled.carried, reconciled.notices, true)
        }
        None => (slicer_project::adopt(loaded.document), Carried::default(), Vec::new(), false),
    };
    let document = Editor::new(document).document().clone();
    source.accept(&document);
    Ok(Opened { document, source, carried, has_project, notices })
}

pub fn save(document: &Document, opened: &Opened, path: &Path) -> Result<(), String> {
    write(document, Some(&opened.source), &opened.carried, path)
}

pub fn write(document: &Document, source: Option<&Source>, carried: &Carried, path: &Path) -> Result<(), String> {
    slicer_threemf::save(document, source, &|compatibility| slicer_project::write(document, compatibility, carried), path)
        .map(|_| ())
        .map_err(|error| format!("save: {}", variant(&error)))
}
