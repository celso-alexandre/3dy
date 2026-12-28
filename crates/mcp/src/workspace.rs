use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use serde_json::{Value, json};
use slicer_editor::{Command, Editor, Item, Revision};
use slicer_model::exchange::FilamentRecord;
use slicer_model::{Document, Machine, MachineId, PlateId};
use slicer_project::{Carried, Notice};
use slicer_threemf::{Source, Warning};

use crate::plates::{self, PlateRefusal};
use crate::aliases::Aliases;
use crate::answer::Answer;
use crate::bounds::Measures;
use crate::folders::Folders;
use crate::knowledge::Knowledge;
use crate::outside::{Control, Outside, Question, Refusal, SliceResult};
use crate::printer::{PrinterChange, PrinterRefusal};
use crate::recovery::{Recoverable, Recovery, Unprotected};
use crate::prices::{Cents, PriceFile, PriceFor, PriceJob, Prices};
use crate::tower::Towers;
use crate::changed::{Behind, Newer};
use crate::project::{OpenError, Opened, SaveDone, SaveFailure, SaveJob, SavedState, Stamp};
use crate::text::{fail, say};
use crate::tools;

pub type Finish = Box<dyn FnOnce(&mut Workspace) -> Step + Send>;

pub enum Step {
    Answer(Answer),
    Busy(Answer),
    Window,
    Work { blocks: bool, run: Box<dyn FnOnce(&Control) -> Finish + Send> },
}

impl From<Result<Answer, Answer>> for Step {
    fn from(result: Result<Answer, Answer>) -> Self {
        Self::Answer(result.unwrap_or_else(|refused| refused))
    }
}

impl Step {
    pub(crate) fn done() -> Self {
        Self::Answer(Answer::new(json!({})))
    }

    pub fn finish(answer: Answer) -> Finish {
        Box::new(move |_| Self::Answer(answer))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub files: Vec<PathBuf>,
    pub links: Vec<String>,
    pub activation: Option<String>,
}

#[derive(Clone)]
pub struct Options {
    pub machines: Vec<Machine>,
    pub prices: PathBuf,
    pub folders: Folders,
    pub outside: Outside,
}

pub struct Tab {
    pub id: String,
    pub path: Option<PathBuf>,
    pub editor: Editor,
    pub selected: Vec<Item>,
    pub notices: Vec<Notice>,
    pub warnings: Vec<Warning>,
    pub file_filaments: Vec<FilamentRecord>,
    pub purge_raised: Vec<PlateId>,
    pub towers: Towers,
    pub linked: usize,
    pub imported: Option<slicer_import::Report>,
    pub(crate) is_own_file: bool,
    pub(crate) source: Option<Arc<Source>>,
    pub(crate) carried: Arc<Carried>,
    pub(crate) saved: Option<SavedState>,
    pub(crate) stamp: Option<Stamp>,
    pub(crate) aliases: Aliases,
    pub(crate) opened_at: SavedState,
    pub(crate) newer: Option<Newer>,
    pub(crate) kept_against: Option<Stamp>,
    pub(crate) behind: Behind,
    target: Option<PathBuf>,
    saving: Weak<()>,
}

impl Tab {
    pub fn source(&self) -> Option<Arc<Source>> {
        self.files().0
    }

    pub fn is_unsaved(&self) -> bool {
        self.saved != Some(SavedState::of(&self.editor)) && !self.is_only_opened()
    }

    pub(crate) fn is_only_opened(&self) -> bool {
        (self.linked > 0 || !self.purge_raised.is_empty() || !self.towers.moved.is_empty()) && self.opened_at == SavedState::of(&self.editor)
    }

    pub fn is_saving(&self) -> bool {
        self.saving.strong_count() > 0
    }

    pub fn is_own_file(&self) -> bool {
        self.is_own_file
    }

    pub fn file_name(&self) -> Option<String> {
        self.path.as_deref().map(crate::folders::shown)
    }
}

pub(crate) struct Snapshot {
    pub document: Document,
    pub state: SavedState,
    pub revision: Revision,
}

impl Snapshot {
    pub fn of(tab: &Tab) -> Self {
        let editor = &tab.editor;
        Self { document: editor.document().clone(), state: SavedState::of(editor), revision: editor.revision() }
    }
}

#[derive(Debug)]
pub enum WindowEvent {
    Opened { tab: String, path: PathBuf, was_open: bool, by_person: bool },
    OpenFailed { path: PathBuf, error: OpenError },
    Shown { tab: String, plate: Option<PlateId> },
    Claude(crate::happening::Happening),
    ClaudeBegan(crate::control::ClaudeCall),
    ClaudeDid(crate::control::Deed),
    ClaudeEnded { id: u64, claude: u32 },
    ClaudeLeft { claude: u32 },
    TakenOver { is_taken_over: bool },
    Closed { tab: String },
    FileChanged { tab: String, path: PathBuf, is_unsaved: bool },
    FileTaken { tab: String, path: PathBuf, revision: Revision },
    ModelChanged { tab: String, path: PathBuf, piece: slicer_model::ObjectId, is_taken: bool, report: Option<Box<slicer_import::ReplaceReport>> },
    DenserFound { tab: String, unit: slicer_model::UnitId, count: Option<u32> },
    Saved { tab: String, path: PathBuf },
    SaveFailed { tab: String, path: Option<PathBuf>, error: SaveFailure },
    SaveNeedsAnswer { tab: String, question: Question, free_name: PathBuf },
    PricesNotSaved { error: String },
    Sliced { tab: String, plate: PlateId },
    Filled { tab: String, count: Option<u32> },
    Counted { tab: String, key: String, count: Option<u32> },
    SliceFailed { tab: String, plate: PlateId, refusal: Refusal },
}

pub(crate) struct Draft {
    pub id: String,
    pub tab: String,
    pub base: Revision,
    pub commands: Vec<Command>,
    pub prices: Vec<(PriceFor, Option<Cents>)>,
    pub names: Vec<String>,
    pub document: Document,
}

pub(crate) struct Sliced {
    pub revision: Revision,
    pub source: Option<Arc<Source>>,
    pub result: SliceResult,
}

const MOST_DRAFTS: usize = 16;
const MOST_EVENTS: usize = 256;

pub struct Workspace {
    pub(crate) tower_places: crate::tower::Known,
    pub launches: Vec<Launch>,
    pub(crate) tabs: Vec<Tab>,
    pub(crate) active: Option<String>,
    pub(crate) machines: Vec<Machine>,
    pub(crate) prices: Prices,
    pub(crate) price_file: Arc<PriceFile>,
    prices_kept: Option<PathBuf>,
    price_version: u64,
    opening: Vec<(PathBuf, Weak<()>)>,
    pub(crate) events: VecDeque<WindowEvent>,
    pub(crate) has_window: bool,
    pub(crate) is_taken_over: bool,
    on_screen: Option<Option<String>>,
    pub(crate) folders: Folders,
    pub(crate) outside: Outside,
    pub(crate) prints: Option<crate::prints::PrintLog>,
    pub(crate) knowledge: &'static Knowledge,
    pub(crate) measures: Measures,
    pub(crate) denser: Option<crate::full::Denser>,
    pub(crate) organizer: crate::organize::Organizer,
    pub(crate) drafts: VecDeque<Draft>,
    pub(crate) slices: HashMap<(String, PlateId), Sliced>,
    pub(crate) heavy: Arc<Mutex<()>>,
    pub(crate) recovery: Option<Recovery>,
    pub(crate) makings: Vec<crate::making::Making>,
    pub(crate) made: Vec<crate::making::Made>,
    pub(crate) checks: Vec<crate::checks::Known>,
    pub(crate) never_begun: Vec<String>,
    pub(crate) next_making: usize,
    pub(crate) next_tab: usize,
    pub(crate) next_draft: usize,
}

pub fn default_machines() -> Vec<Machine> {
    let machine = |id: &str, name: &str, model: &str, places: &[&str], bed: [u32; 3]| Machine {
        id: MachineId(id.into()),
        name: name.into(),
        printer_model: model.into(),
        places: places.iter().map(|place| (*place).to_owned()).collect(),
        bed,
        nozzle: slicer_model::USUAL_NOZZLE.into(),
    };
    let kobra = "Anycubic Kobra X";
    vec![
        machine("kobra_x", "Kobra X", kobra, &["Kobra 1", "Kobra 2", "Kobra 3", "Kobra 4"], [260; 3]),
        machine(
            "kobra_x7",
            &say!("machine.with_ace"),
            kobra,
            &["Kobra 1", "Kobra 2", "Kobra 3", "ACE 1", "ACE 2", "ACE 3", "ACE 4"],
            [260; 3],
        ),
        machine("a1_mini", "A1 mini", "Bambu Lab A1 mini", &[&say!("machine.single_place")], [180; 3]),
    ]
}

impl Workspace {
    pub fn keep_prints(&mut self, log: crate::prints::PrintLog) {
        self.prints = Some(log);
    }

    pub fn use_machines(&mut self, machines: Vec<Machine>) {
        for tab in &mut self.tabs {
            tab.editor.set_machines(machines.clone());
        }
        self.machines = machines;
    }

    pub fn follow_language(&mut self) {
        self.knowledge = Knowledge::standard();
    }

    pub fn new(options: Options) -> std::io::Result<Self> {
        let (prices, prices_kept) = Prices::rescued(&options.prices);
        Ok(Self {
            tower_places: Default::default(),
            launches: Vec::new(),
            tabs: Vec::new(),
            active: None,
            machines: options.machines,
            prices,
            price_file: Arc::new(PriceFile::new(options.prices)),
            prices_kept,
            price_version: 0,
            opening: Vec::new(),
            events: VecDeque::new(),
            has_window: true,
            is_taken_over: false,
            on_screen: None,
            folders: options.folders,
            outside: options.outside,
            prints: None,
            knowledge: Knowledge::standard(),
            measures: Measures::default(),
            denser: None,
            organizer: Default::default(),
            drafts: VecDeque::new(),
            slices: HashMap::new(),
            heavy: Arc::default(),
            recovery: None,
            makings: Vec::new(),
            made: Vec::new(),
            never_begun: Vec::new(),
            checks: Vec::new(),
            next_making: 1,
            next_tab: 1,
            next_draft: 1,
        })
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn tab_mut(&mut self, id: &str) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn active(&self) -> Option<&Tab> {
        self.tabs.iter().find(|tab| Some(&tab.id) == self.active.as_ref())
    }

    pub fn note_on_screen(&mut self, id: Option<&str>) {
        if self.on_screen.as_ref().is_none_or(|known| known.as_deref() != id) {
            self.on_screen = Some(id.map(str::to_owned));
        }
    }

    pub(crate) fn person_sees(&self, id: &str) -> Value {
        let is_active = self.active.as_deref() == Some(id);
        match &self.on_screen {
            _ if !self.has_window => json!(false),
            None => json!(is_active),
            Some(shown) if shown.as_deref() == Some(id) => json!(true),
            Some(_) if is_active => json!("in a moment"),
            Some(_) => json!(false),
        }
    }

    pub(crate) fn without_changes_by_claude(&mut self, work: impl FnOnce(&mut Self) -> Step) -> Step {
        let running: Vec<String> = self.tabs.iter().filter(|tab| !tab.editor.is_claude_paused()).map(|tab| tab.id.clone()).collect();
        self.tabs.iter_mut().for_each(|tab| tab.editor.pause_claude(true));
        let step = work(self);
        self.tabs.iter_mut().filter(|tab| running.contains(&tab.id)).for_each(|tab| tab.editor.pause_claude(false));
        step
    }

    pub fn show(&mut self, id: &str) {
        if self.tabs.iter().any(|tab| tab.id == id) {
            self.active = Some(id.to_owned());
        }
    }

    pub fn close(&mut self, id: &str) -> Option<Tab> {
        let position = self.tabs.iter().position(|tab| tab.id == id)?;
        let tab = self.tabs.remove(position);
        if let Some(recovery) = &mut self.recovery {
            recovery.forget(id);
        }
        self.stop_makings_of(id);
        self.drafts.retain(|draft| draft.tab != id);
        self.slices.retain(|(owner, _), _| owner != id);
        if self.tabs.is_empty() {
            crate::prepared::forget();
            crate::strength::forget();
        }
        if self.active.as_deref() == Some(id) {
            self.active = self.tabs.get(position.min(self.tabs.len().saturating_sub(1))).map(|tab| tab.id.clone());
        }
        Some(tab)
    }

    pub fn split_plate(&mut self, tab: &str, plate: &PlateId) -> Result<Vec<Command>, PlateRefusal> {
        let own = self.tabs.iter().find(|open| open.id == tab).ok_or(PlateRefusal::NotPossible)?;
        plates::split(own.editor.document(), &self.machines, &mut self.measures, plate, "plate ")
    }

    pub fn gather_plates(&self, tab: &str, plates: &[PlateId]) -> Result<Vec<Command>, PlateRefusal> {
        let own = self.tabs.iter().find(|open| open.id == tab).ok_or(PlateRefusal::NotPossible)?;
        let source = own.source();
        plates::gather(own.editor.document(), &self.machines, plates, |plate| source.as_ref().map_or(0, |source| source.pauses(plate) + source.layer_codes(plate).len()))
    }

    pub fn printer_change(&mut self, tab: &str, plate: &PlateId, machine: &MachineId) -> Result<PrinterChange, PrinterRefusal> {
        let own = self.tabs.iter().find(|open| open.id == tab).ok_or(PrinterRefusal::NoSuchPlate)?;
        let catalog = crate::profiles::printer_catalog().ok();
        crate::printer::printer_change(own.editor.document(), plate, machine, &self.machines, catalog, &mut self.measures)
    }

    pub fn keep_recovery(&mut self, folder: PathBuf) -> std::io::Result<()> {
        self.recovery = Some(Recovery::open(folder)?);
        Ok(())
    }

    pub fn recoverable(&self) -> &[Recoverable] {
        self.recovery.as_ref().map_or(&[], |recovery| &recovery.found)
    }

    pub fn unprotected(&self, tab: &str) -> Option<Unprotected> {
        self.recovery.as_ref()?.unprotected(tab)
    }

    pub fn put_off_recovery(&mut self, id: &str) {
        if let Some(recovery) = &mut self.recovery {
            recovery.put_off(id);
        }
    }

    pub fn discard_recovery(&mut self, id: &str) {
        if let Some(recovery) = &mut self.recovery {
            recovery.discard(id);
        }
    }

    pub fn end_recovery(&mut self) {
        if let Some(recovery) = &mut self.recovery {
            recovery.end();
        }
    }

    pub(crate) fn restore(&mut self, found: &Recoverable, opened: Opened) {
        let same = |tab: &&Tab| found.path.is_some() && tab.path == found.path;
        let open = self.tabs.iter().find(same).map(|tab| (tab.id.clone(), tab.is_unsaved()));
        let mut path = found.path.clone();
        match open {
            Some((_, true)) => path = None,
            Some((id, false)) => {
                self.close(&id);
                self.tell(WindowEvent::Closed { tab: id });
            }
            None => {}
        }
        let position = self.add_opened(opened);
        let tab = &mut self.tabs[position];
        (tab.path, tab.is_own_file, tab.stamp, tab.saved) = (path, found.is_own, found.stamp, None);
        tab.notices.clear();
        if let Some(recovery) = &mut self.recovery {
            recovery.adopt(tab, &found.id, Instant::now());
        }
        let event = WindowEvent::Opened { tab: tab.id.clone(), path: found.path.clone().unwrap_or_default(), was_open: false, by_person: true };
        self.tell(event);
    }

    pub fn damaged_prices(&self) -> Option<&Path> {
        self.prices_kept.as_deref()
    }

    pub fn prices(&self) -> &Prices {
        &self.prices
    }

    pub fn call(&mut self, tool: &str, arguments: &Value) -> Step {
        match tool {
            "find_files" => tools::files::find(self, arguments),
            "open_document" => tools::files::open(self, arguments),
            "save_document" => tools::files::save(self, arguments),
            "tabs" => tools::files::tabs(self, arguments),
            "inspect" if arguments.get("compare").is_some() => tools::outside::compare(self, arguments),
            "inspect" if tools::texts(arguments, "what").iter().any(|what| what == "strength") => tools::strength::inspect(self, arguments),
            "inspect" => tools::inspect::inspect(self, arguments).into(),
            "edit" => tools::edit::edit(self, arguments),
            "paint" => tools::paint::paint(self, arguments),
            "fill_plate" => tools::fill::fill_plate(self, arguments),
            "history" => tools::edit::history(self, arguments),
            "view" => tools::outside::view(self, arguments),
            "slice" => tools::outside::slice(self, arguments),
            "export" => tools::outside::export(self, arguments),
            "print" => tools::outside::print(self, arguments).into(),
            _ => Step::Answer(fail!("unknown_tool")),
        }
    }

    pub fn take_events(&mut self) -> Vec<WindowEvent> {
        self.events.drain(..).collect()
    }

    pub(crate) fn tell(&mut self, event: WindowEvent) {
        self.events.push_back(event);
        if self.events.len() > MOST_EVENTS {
            self.events.pop_front();
        }
    }

    pub fn opening(&self) -> Vec<&Path> {
        self.opening.iter().filter(|(_, busy)| busy.strong_count() > 0).map(|(path, _)| path.as_path()).collect()
    }

    pub(crate) fn begin_open(&mut self, path: &Path) -> Arc<()> {
        let busy = Arc::new(());
        self.opening.retain(|(_, busy)| busy.strong_count() > 0);
        self.opening.push((path.to_path_buf(), Arc::downgrade(&busy)));
        busy
    }

    pub(crate) fn begin_save(
        &mut self,
        id: &str,
        target: PathBuf,
        expected: Option<Stamp>,
        snapshot: Snapshot,
    ) -> Result<SaveJob, SaveFailure> {
        let is_target = |tab: &Tab| {
            let is_written = tab.is_saving() && tab.target.as_ref() == Some(&target);
            tab.id != id && (tab.path.as_ref() == Some(&target) || is_written)
        };
        if self.tabs.iter().any(is_target) {
            return Err(SaveFailure::OpenInOtherTab);
        }
        let tab = self.tab_mut(id).ok_or(SaveFailure::Closed)?;
        if tab.is_saving() {
            return Err(SaveFailure::AlreadySaving);
        }
        let busy = Arc::new(());
        tab.saving = Arc::downgrade(&busy);
        tab.target = Some(target.clone());
        let (source, carried) = tab.files();
        let Snapshot { document, state, revision } = snapshot;
        Ok(SaveJob { tab: id.to_owned(), target, expected, document, state, revision, source, carried, busy })
    }

    pub(crate) fn finish_save(&mut self, done: SaveDone) -> Result<Answer, Answer> {
        let SaveDone { tab: id, target, state, revision, result, busy } = done;
        drop(busy);
        let stamp = match result {
            Ok(stamp) => stamp,
            Err(error) => {
                let answer = tools::files::save_refused(&error, Some(&target));
                self.tell(WindowEvent::SaveFailed { tab: id, path: Some(target), error });
                return Err(answer);
            }
        };
        let mut before = None;
        if let Some(tab) = self.tab_mut(&id) {
            tab.stamp = stamp;
            tab.newer = None;
            tab.kept_against = None;
            tab.behind.saved();
            before = tab.path.replace(target.clone());
            tab.is_own_file = true;
            tab.saved = Some(state);
        }
        let shown = target.to_string_lossy().into_owned();
        let answer = match before {
            Some(before) if before == target => Answer::new(json!({"saved": shown, "updated_the_same_file": true})),
            Some(before) => Answer::new(json!({"saved": shown, "unchanged_original": before.to_string_lossy()})),
            None => Answer::new(json!({"saved": shown})),
        };
        self.tell(WindowEvent::Saved { tab: id, path: target });
        Ok(answer.with("rev", revision.0))
    }

    pub(crate) fn change_prices(&mut self, changes: &[(PriceFor, Option<Cents>)]) -> (Vec<Option<Cents>>, PriceJob) {
        let before = changes.iter().map(|(which, price)| self.prices.set(which, *price)).collect();
        self.price_version += 1;
        (before, self.price_file.job(self.prices.clone(), self.price_version))
    }

    pub(crate) fn restore_prices(
        &mut self,
        changes: &[(PriceFor, Option<Cents>)],
        before: &[Option<Cents>],
        error: &std::io::Error,
    ) {
        for ((which, price), before) in changes.iter().zip(before).rev() {
            if self.prices.get(which) == *price {
                self.prices.set(which, *before);
            }
        }
        self.tell(WindowEvent::PricesNotSaved { error: error.to_string() });
    }

    pub(crate) fn find_tab(&self, arguments: &Value) -> Result<usize, Answer> {
        let wanted = arguments.get("doc").and_then(Value::as_str).or(self.active.as_deref());
        let Some(wanted) = wanted else { return Err(fail!("no_document")) };
        self.tabs.iter().position(|tab| tab.id == wanted).ok_or_else(|| {
            let open: Vec<&String> = self.tabs.iter().map(|tab| &tab.id).collect();
            fail!("not_found.tab").with("valid", json!(open))
        })
    }

    pub(crate) fn add_tab(&mut self, tab: impl FnOnce(String) -> Tab) -> usize {
        let id = format!("d{}", self.next_tab);
        self.next_tab += 1;
        let mut tab = tab(id.clone());
        tab.editor.set_machines(self.machines.clone());
        tab.editor.set_known_settings(self.knowledge.keys());
        self.tabs.push(tab);
        self.active = Some(id);
        self.tabs.len() - 1
    }

    pub(crate) fn add_opened(&mut self, opened: Opened) -> usize {
        let behind = Behind::of_model(&opened);
        self.add_tab(|id| Tab {
            id,
            path: Some(opened.path),
            aliases: Aliases::of(opened.editor.document()),
            saved: Some(opened.saved),
            purge_raised: opened.purge_raised,
            towers: opened.towers,
            linked: opened.linked,
            opened_at: SavedState::of(&opened.editor),
            newer: None,
            kept_against: None,
            behind,
            target: None,
            editor: opened.editor,
            selected: Vec::new(),
            notices: opened.notices,
            warnings: opened.warnings,
            file_filaments: opened.file_filaments,
            is_own_file: opened.has_project,
            source: opened.source.map(Arc::new),
            imported: opened.imported,
            carried: Arc::new(opened.carried),
            stamp: opened.stamp,
            saving: Weak::new(),
        })
    }

    pub(crate) fn add_draft(&mut self, draft: impl FnOnce(String) -> Draft) -> String {
        let id = format!("dr{}", self.next_draft);
        self.next_draft += 1;
        self.drafts.push_back(draft(id.clone()));
        if self.drafts.len() > MOST_DRAFTS {
            self.drafts.pop_front();
        }
        id
    }

    pub fn add_document(&mut self, document: Document) -> String {
        let editor = Editor::new(document);
        let position = self.add_tab(|id| Tab {
            id,
            path: None,
            aliases: Aliases::of(editor.document()),
            selected: Vec::new(),
            notices: Vec::new(),
            warnings: Vec::new(),
            file_filaments: Vec::new(),
            purge_raised: Vec::new(),
            towers: Towers::default(),
            linked: 0,
            opened_at: SavedState::of(&editor),
            newer: None,
            kept_against: None,
            behind: Behind::default(),
            editor,
            target: None,
            is_own_file: false,
            source: None,
            imported: None,
            carried: Arc::default(),
            saved: None,
            stamp: None,
            saving: Weak::new(),
        });
        self.tabs[position].id.clone()
    }
}
