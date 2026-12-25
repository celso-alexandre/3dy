use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use serde::{Deserialize, Serialize};
use slicer_editor::{Command, Editor, Item, Revision};
use slicer_model::shared::{Shared, with_shared};
use slicer_model::{Document, PlateId};

use crate::aliases::Aliases;
use crate::changed::Behind;
use crate::prices::{Cents, PriceFor};
use crate::project::SavedState;
use crate::tower::Towers;
use crate::workspace::{Draft, Tab};

#[derive(Serialize)]
struct TabRecord<'a> {
    editor: &'a Editor,
    aliases: &'a Aliases,
    saved: Option<SavedState>,
    opened_at: SavedState,
    purge_raised: &'a [PlateId],
    towers: &'a Towers,
    linked: usize,
    behind: &'a Behind,
    selected: &'a [Item],
    drafts: Vec<DraftRecord<'a>>,
}

#[derive(Serialize)]
struct DraftRecord<'a> {
    id: &'a str,
    base: Revision,
    commands: &'a [Command],
    prices: &'a [(PriceFor, Option<Cents>)],
    names: &'a [String],
    document: &'a Document,
}

#[derive(Debug, Deserialize)]
pub(crate) struct KeptTab {
    pub editor: Editor,
    pub aliases: Aliases,
    pub saved: Option<SavedState>,
    pub opened_at: SavedState,
    pub purge_raised: Vec<PlateId>,
    #[serde(default)]
    pub towers: Towers,
    pub linked: usize,
    pub behind: Behind,
    pub selected: Vec<Item>,
    pub drafts: Vec<KeptDraft>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct KeptDraft {
    id: String,
    base: Revision,
    commands: Vec<Command>,
    prices: Vec<(PriceFor, Option<Cents>)>,
    names: Vec<String>,
    document: Document,
}

impl KeptDraft {
    pub fn into_draft(self, tab: String) -> Draft {
        let Self { id, base, commands, prices, names, document } = self;
        Draft { id, tab, base, commands, prices, names, document }
    }
}

pub(crate) fn write<'a>(tab: &Tab, drafts: impl Iterator<Item = &'a Draft>, path: &Path) -> io::Result<()> {
    let drafts = drafts.map(|draft| DraftRecord {
        id: &draft.id,
        base: draft.base,
        commands: &draft.commands,
        prices: &draft.prices,
        names: &draft.names,
        document: &draft.document,
    });
    let record = TabRecord {
        editor: &tab.editor,
        aliases: &tab.aliases,
        saved: tab.saved,
        opened_at: tab.opened_at,
        purge_raised: &tab.purge_raised,
        towers: &tab.towers,
        linked: tab.linked,
        behind: &tab.behind,
        selected: &tab.selected,
        drafts: drafts.collect(),
    };
    let (text, shapes) = with_shared(Shared::default(), || serde_json::to_vec(&record));
    let text = text?;
    let mut file = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(path)?;
    file.write_all(&(text.len() as u64).to_le_bytes())?;
    file.write_all(&text)?;
    file.write_all(&shapes.to_bytes())
}

pub(crate) fn read(path: &Path, known: &Document) -> io::Result<KeptTab> {
    let bytes = std::fs::read(path)?;
    let broken = || io::Error::from(io::ErrorKind::InvalidData);
    let (length, rest) = bytes.split_first_chunk::<8>().ok_or_else(broken)?;
    let length = usize::try_from(u64::from_le_bytes(*length)).map_err(|_| broken())?;
    let (text, shapes) = rest.split_at_checked(length).ok_or_else(broken)?;
    let mut shapes = Shared::from_bytes(shapes).ok_or_else(broken)?;
    shapes.reuse(known.objects.values().flat_map(|object| &object.parts));
    Ok(with_shared(shapes, || serde_json::from_slice(text)).0?)
}
