use slicer_editor::{Revision, Section};
use slicer_profiles::{Change, DropReason, Retargeted, SMOOTH_PLATE, TEXTURED_PLATE};

use crate::notices::setting_words;
use crate::text::{count, fill, text};

pub struct Report {
    pub title: String,
    pub lines: Vec<String>,
    pub revision: Revision,
}

const MOST_NAMES: usize = 3;

fn names<'a>(keys: impl Iterator<Item = &'a String>) -> Option<String> {
    let mut names: Vec<String> = Vec::new();
    for name in keys.map(|key| setting_words(key)) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let more = names.len().saturating_sub(MOST_NAMES);
    names.truncate(MOST_NAMES);
    let listed = names.join(", ");
    match (names.is_empty(), more) {
        (true, _) => None,
        (false, 0) => Some(listed),
        (false, more) => Some(fill("change.and_more", &[("names", &listed), ("count", &more.to_string())])),
    }
}

fn plate_words(kind: &str) -> String {
    match kind {
        TEXTURED_PLATE => text("change.textured").to_owned(),
        SMOOTH_PLATE => text("change.smooth").to_owned(),
        other => other.to_owned(),
    }
}

pub fn lines(change: &Retargeted, is_moved: bool) -> Vec<String> {
    let changes = &change.changes;
    let mut lines = Vec::new();
    let mut listed = |key: &str, names: Option<String>| lines.extend(names.map(|names| fill(key, &[("names", &names)])));
    let dropped = |ours: fn(&DropReason) -> bool| {
        changes.iter().filter_map(move |change| match change {
            Change::Dropped { key, reason, .. } if ours(reason) => Some(key),
            _ => None,
        })
    };
    listed("change.kept", names(change.kept.iter().filter(|kept| !matches!(kept.section, Section::Filament(_))).map(|kept| &kept.key)));
    let back = |reason: &DropReason| matches!(reason, DropReason::MachineDependent | DropReason::ShopRule | DropReason::MissingColor);
    listed("change.dropped", names(dropped(back)));
    listed("change.piece_settings", names(change.piece_settings.iter().map(|setting| &setting.key)));
    for change in changes {
        match change {
            Change::PlateType { to, .. } => lines.push(fill("change.plate_type", &[("plate", &plate_words(to))])),
            Change::MaterialGuessed { from, to, .. } => lines.push(fill("change.guessed", &[("from", from), ("to", to)])),
            Change::Limited { key, from, to } => {
                let number = |value: &String| slicer_language::decimal(&value);
                lines.push(fill("change.limited", &[("name", &setting_words(key)), ("from", &number(from)), ("to", &number(to))]));
            }
            Change::PurgeIntoInfill { on } => lines.push(text(if *on { "change.purge_inside" } else { "change.purge_outside" }).to_owned()),
            _ => {}
        }
    }
    if dropped(|reason| *reason == DropReason::CustomGcode).next().is_some() {
        lines.push(text("change.commands").to_owned());
    }
    let rolls = changes.iter().filter(|change| matches!(change, Change::FeederPlace { from: Some(_), to: Some(_), .. })).count();
    if rolls > 0 {
        lines.push(count("change.rolls", rolls));
    }
    if is_moved {
        lines.push(text("change.moved").to_owned());
    }
    lines.dedup();
    lines
}
