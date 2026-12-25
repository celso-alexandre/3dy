mod build;
mod filaments;
mod links;
mod plates;
mod restore;
mod settings;
mod units;

use std::collections::{BTreeMap, BTreeSet};

use slicer_model::exchange::{Evidence, ObjectEvidence};
use slicer_model::{Document, ObjectId};

use crate::carried::Carried;
use crate::freeze::adopt;
use crate::gcode::changed_gcode;
use crate::notice::Notice;
use crate::parse::{ProjectError, parse};
use crate::schema::Project;

#[derive(Clone, Debug, PartialEq)]
pub struct Reconciled {
    pub document: Document,
    pub notices: Vec<Notice>,
    pub carried: Carried,
}

pub struct Context<'a> {
    pub saved: &'a Project,
    pub loaded: &'a Document,
    pub evidence: &'a Evidence,
    pub found: BTreeMap<&'a ObjectId, &'a ObjectEvidence>,
}

#[derive(Default)]
pub struct FreshNames(BTreeSet<String>);

impl FreshNames {
    pub fn reserving<'a>(names: impl Iterator<Item = &'a String>) -> Self {
        Self(names.cloned().collect())
    }

    pub fn fresh(&mut self, wanted: &str) -> String {
        let mut name = wanted.to_owned();
        let mut copy = 1_usize;
        while !self.0.insert(name.clone()) {
            copy += 1;
            name = format!("{wanted}-{copy}");
        }
        name
    }
}

pub fn reconcile(document: Document, project: &[u8], evidence: &Evidence) -> Reconciled {
    let loaded = adopt(document);
    if project.is_empty() {
        let had_project = evidence.objects.iter().any(|object| object.token.is_some());
        return unapplied(loaded, had_project.then_some(Notice::ProjectMissing), Carried::default());
    }
    match parse(project) {
        Ok((mut saved, unknown)) => {
            let repaired = saved.freeze_profiles();
            let mut notices: Vec<Notice> = repaired
                .into_iter()
                .map(|(claimed, actual)| Notice::ProfileRepaired { claimed, actual })
                .collect();
            let found = evidence.objects.iter().map(|object| (&object.object, object)).collect();
            let context = Context { saved: &saved, loaded: &loaded, evidence, found };
            let mut document = apply(&context, &mut notices);
            notices.extend(units::settle(&mut document));
            notices.extend(changed_gcode(&document));
            Reconciled { document, notices, carried: Carried { unknown, newer: None } }
        }
        Err(ProjectError::Newer { major, minor }) => {
            let carried = Carried { unknown: None, newer: Some(project.to_vec()) };
            unapplied(loaded, Some(Notice::ProjectNewer { major, minor }), carried)
        }
        Err(error) => {
            unapplied(loaded, Some(Notice::ProjectDamaged { reason: error.to_string() }), Carried::default())
        }
    }
}

fn unapplied(mut document: Document, notice: Option<Notice>, carried: Carried) -> Reconciled {
    let mut notices: Vec<Notice> = notice.into_iter().collect();
    notices.extend(units::settle(&mut document));
    notices.extend(changed_gcode(&document));
    Reconciled { document, notices, carried }
}

fn apply(context: &Context, notices: &mut Vec<Notice>) -> Document {
    let filaments = filaments::match_filaments(context);
    let links = links::link_objects(context, &filaments);
    let matching = plates::match_plates(context, &filaments, &links);
    let restored = restore::restore_objects(context, &filaments, &links, &matching);
    build::build(context, &filaments, &matching, restored, notices)
}
