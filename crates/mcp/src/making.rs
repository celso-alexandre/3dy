use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use slicer_editor::{Batch, Command, ErrorKind, MissingPlacements, Origin};
use slicer_import::{ImportError, Imported, Photo};
use slicer_layout::{RoomProblem, make_room};
use slicer_model::{
    ColorId, Document, MachineId, Mesh, Object, ObjectId, Part, PartId, PartKind, Placement, PlacementId, PlateId, Settings, SlotIndex, Transform,
};

use crate::answer::Answer;
use crate::folders::shown;
use crate::outside::{Control, Generator, MakingNews, MakingStage, Refusal};
use crate::text::{fail, say};
use crate::project::empty_project;
use crate::tools::compile::{Compiler, plate_target};
use crate::tools::edit::{Ready, commit, fill_purge};
use crate::tools::{number, space, text};
use crate::workspace::{Finish, Step, WindowEvent, Workspace};

pub const USUAL_SIZE: f64 = 60.0;
const SMALLEST_SIZE: f64 = 5.0;
const LARGEST_SIZE: f64 = 1000.0;
const MOST_WAITING: usize = 4;
const MOST_MADE: usize = 16;
const SHOWN_SIDE: usize = 512;
const LARGEST_PICTURE: u64 = 256 << 20;
const USUAL_WIDTH: f64 = 0.6;
const TRY_AGAIN: Duration = Duration::from_millis(250);
const LONGEST_HOLD: Duration = Duration::from_secs(10 * 60);
const NEW_PLATE: &str = "plate for the made piece";
const REINFORCE_FIRST: &str = "it would break: edit reinforce on this piece before anything else, then look at it with view and tell the person its size";
const LOOK_FIRST: &str = "look at it with view and tell the person its size; a side the picture does not show is a guess";

#[derive(Clone, Debug, PartialEq)]
pub struct ModelWish {
    pub tab: String,
    pub plate: PlateId,
    pub name: String,
    pub longest_side: f64,
    pub origin: Origin,
    pub label: String,
}

#[derive(Clone, Debug)]
pub struct Look {
    pub stage: MakingStage,
    pub behind: Option<String>,
    pub shape: Option<Arc<Mesh>>,
    pub began: Instant,
    pub left: Option<(Instant, Duration)>,
    pub failure: Option<String>,
}

impl Look {
    pub fn left(&self) -> Option<Duration> {
        self.left.map(|(told, left)| left.saturating_sub(told.elapsed()))
    }

    fn share(&self) -> Option<f64> {
        let (left, passed) = (self.left()?.as_secs_f64(), self.began.elapsed().as_secs_f64());
        Some((passed / (passed + left.max(1.0))).min(0.99))
    }
}

pub struct Making {
    pub id: String,
    pub wish: ModelWish,
    pub photo: Arc<Photo>,
    pub center: [f64; 2],
    width: Option<[f64; 2]>,
    picture: Arc<Vec<u8>>,
    source: PathBuf,
    is_own_project: bool,
    weak: Option<Weak>,
    look: Arc<Mutex<Look>>,
    stop: Arc<Mutex<Option<Control>>>,
    is_stopped: Arc<AtomicBool>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Made {
    pub id: String,
    pub tab: String,
    pub name: String,
    pub pieces: Vec<PlacementId>,
    pub took: Duration,
    pub weak: Option<Weak>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Weak {
    pub width: f64,
    pub needed: f64,
    pub is_neck: bool,
}

fn weakest(document: &Document, control: &Control) -> Option<Weak> {
    const AS_IT_IS: crate::bounds::Linear = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0];
    let report = crate::strength::strength_of(document.objects.values().next()?, &AS_IT_IS, control.stop())?;
    let weak = report.joints.iter().filter(|joint| joint.risk() < slicer_strength::Risk::Doubtful);
    let worst = weak.min_by(|a, b| (a.width / a.needed()).total_cmp(&(b.width / b.needed())))?;
    Some(Weak { width: worst.width, needed: worst.needed(), is_neck: worst.is_neck })
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Making {
    pub fn look(&self) -> Look {
        locked(&self.look).clone()
    }

    fn stop(&self) {
        self.is_stopped.store(true, Ordering::Release);
        if let Some(control) = &*locked(&self.stop) {
            control.cancel();
        }
    }
}

impl MakingStage {
    pub fn words(self) -> String {
        match self {
            Self::Waiting => say!("making.waiting"),
            Self::Looking => say!("making.looking"),
            Self::Finding => say!("making.finding"),
            Self::Smoothing => say!("making.smoothing"),
            Self::Coloring => say!("making.coloring"),
            Self::Adding => say!("making.adding"),
        }
    }
}

struct Picture {
    photo: Arc<Photo>,
    bytes: Arc<Vec<u8>>,
}

fn picture(path: &Path) -> Result<Picture, Answer> {
    let is_small = std::fs::metadata(path).is_ok_and(|details| details.is_file() && details.len() <= LARGEST_PICTURE);
    let bytes = slicer_package::door::read(path).ok().filter(|_| is_small).ok_or_else(|| fail!("not_found.file"))?;
    prepared(Photo::read(&bytes).ok_or_else(|| fail!("making.not_a_picture"))?)
}

fn prepared(photo: Photo) -> Result<Picture, Answer> {
    let bytes = photo.to_png().ok_or_else(|| fail!("making.not_a_picture"))?;
    Ok(Picture { photo: Arc::new(photo.within(SHOWN_SIDE)), bytes: Arc::new(bytes) })
}

pub(crate) fn wanted(workspace: &mut Workspace, arguments: &Value) -> Option<Step> {
    let operations = arguments.get("ops").and_then(Value::as_array)?;
    let is_photo = |operation: &&Value| text(operation, "op") == Some("import") && text(operation, "path").is_some_and(crate::folders::is_picture);
    let operation = operations.iter().find(is_photo)?;
    if operations.len() > 1 || crate::tools::is_on(arguments, "dry_run") {
        return Some(Step::Answer(fail!("making.alone")));
    }
    let step = wish(workspace, arguments, operation).and_then(|wish| {
        let path = workspace.folders.picture(text(operation, "path").unwrap_or_default())?;
        begin(workspace, wish, &path)
    });
    Some(step.unwrap_or_else(Step::Answer))
}

fn wish(workspace: &mut Workspace, arguments: &Value, operation: &Value) -> Result<ModelWish, Answer> {
    let position = workspace.find_tab(arguments)?;
    let label = crate::tools::edit::label(arguments);
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let tab = &mut tabs[position];
    let (id, revision) = (tab.id.clone(), tab.editor.revision());
    let plate = Compiler::new(tab, machines, measures, label.clone(), revision).plate(text(operation, "plate").unwrap_or_default())?;
    let path = Path::new(text(operation, "path").unwrap_or_default());
    let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    Ok(ModelWish { tab: id, plate, name, longest_side: number(operation, "size_mm").unwrap_or(USUAL_SIZE), origin: Origin::Claude, label })
}

pub(crate) fn begin(workspace: &mut Workspace, wish: ModelWish, path: &Path) -> Result<Step, Answer> {
    room(workspace, &wish, None)?;
    let generator = workspace.outside.generator.clone();
    if !generator.is_available() {
        return Err(Refusal::NotAvailable(crate::outside::Feature::Making).into());
    }
    let path = path.to_path_buf();
    Ok(Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            control.report(MakingStage::Looking.words(), None);
            let found = picture(&path).and_then(|picture| Ok((picture, generator.ready().map_err(Answer::from)?)));
            let (picture, expected) = match found {
                Ok(found) => found,
                Err(answer) => return Step::finish(answer),
            };
            if control.is_cancelled() {
                return Step::finish(fail!("cancelled"));
            }
            Box::new(move |workspace: &mut Workspace| place(workspace, wish, picture, expected).unwrap_or_else(Step::Answer)) as Finish
        }),
    })
}

pub(crate) fn begin_project(workspace: &mut Workspace, path: PathBuf, pasted: Option<Photo>, machine: Option<MachineId>, longest_side: f64, origin: Origin) -> Step {
    let generator = workspace.outside.generator.clone();
    if !generator.is_available() {
        return Step::Answer(Refusal::NotAvailable(crate::outside::Feature::Making).into());
    }
    let machine = machine.or_else(|| workspace.active()?.editor.document().plates.first()?.machine.clone());
    let busy = workspace.begin_open(&path);
    Step::Work {
        blocks: true,
        run: Box::new(move |control| {
            control.report(say!("stage.opening", file = shown(&path)), None);
            let is_pasted = pasted.is_some();
            let found = pasted.map_or_else(|| picture(&path), prepared).and_then(|picture| {
                let expected = generator.ready().map_err(Answer::from)?;
                let target = unused(&path, |_| false);
                let project = empty_project(target, machine.as_ref()).ok_or_else(|| fail!("making.failed"))?;
                Ok((picture, expected, project))
            });
            let found = if control.is_cancelled() { Err(fail!("cancelled")) } else { found };
            Box::new(move |workspace: &mut Workspace| {
                drop(busy);
                let (picture, expected, mut project) = match found {
                    Ok(found) => found,
                    Err(answer) => return Step::Answer(answer),
                };
                let is_going = |making: &&Making| !is_pasted && making.is_own_project && making.source == path && making.look().failure.is_none();
                if let Some(tab) = workspace.makings.iter().find(is_going).map(|making| making.wish.tab.clone()) {
                    return Step::Answer(shown_again(workspace, &tab, path, origin));
                }
                project.path = unused(&path, |target| workspace.tabs.iter().any(|tab| tab.path.as_deref() == Some(target)));
                let target = project.path.clone();
                let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                let position = workspace.add_opened(project);
                let tab = workspace.tabs[position].id.clone();
                let plate = workspace.tabs[position].editor.document().plates[0].id.clone();
                let label = say!("making.step", name = name);
                let wish = ModelWish { tab: tab.clone(), plate, name, longest_side, origin, label };
                match place(workspace, wish, picture, expected) {
                    Ok(step) => {
                        workspace.makings.iter_mut().filter(|making| making.wish.tab == tab).for_each(|making| {
                            (making.is_own_project, making.source) = (true, path.clone());
                        });
                        workspace.tell(WindowEvent::Opened { tab, path: target, was_open: false, by_person: origin == Origin::Person });
                        step
                    }
                    Err(answer) => {
                        drop(workspace.close(&tab));
                        Step::Answer(answer)
                    }
                }
            }) as Finish
        }),
    }
}

fn unused(picture: &Path, is_taken: impl Fn(&Path) -> bool) -> PathBuf {
    let stem = picture.file_stem().unwrap_or_default().to_string_lossy();
    let numbered = (2_u64..).map(|number| picture.with_file_name(format!("{stem} {number}.3mf")));
    let mut names = std::iter::once(picture.with_file_name(format!("{stem}.3mf"))).chain(numbered);
    names.find(|name| !name.exists() && !is_taken(name)).unwrap_or_else(|| picture.with_extension("3mf"))
}

fn shown_again(workspace: &mut Workspace, tab: &str, path: PathBuf, origin: Origin) -> Answer {
    workspace.show(tab);
    workspace.tell(WindowEvent::Opened { tab: tab.to_owned(), path, was_open: true, by_person: origin == Origin::Person });
    let position = workspace.tabs.iter().position(|own| own.id == tab).unwrap_or_default();
    Answer::new(crate::tools::inspect::summary(workspace, position)).with("was_open", true).with("next", "its model is still being made: follow it with job")
}

fn room(workspace: &Workspace, wish: &ModelWish, own: Option<(&str, [f64; 2])>) -> Result<[f64; 2], Answer> {
    let tab = workspace.tabs.iter().find(|tab| tab.id == wish.tab).ok_or_else(|| fail!("not_found.tab"))?;
    let going = |making: &&Making| making.look().failure.is_none();
    if own.is_none() && workspace.makings.iter().filter(going).count() >= MOST_WAITING {
        return Err(fail!("too_many_requests"));
    }
    let size = wish.longest_side;
    if !(SMALLEST_SIZE..=LARGEST_SIZE).contains(&size) {
        return Err(fail!("making.size", least = SMALLEST_SIZE, most = LARGEST_SIZE));
    }
    let others = workspace.makings.iter().filter(|making| making.wish.tab == wish.tab && making.wish.plate == wish.plate && own.is_none_or(|(id, _)| making.id != id)).filter(going);
    let no_room = || fail!("making.no_room", size = size.round());
    let mut document = tab.editor.document().clone();
    let plate = document.plates.iter().position(|plate| plate.id == wish.plate).ok_or_else(|| fail!("making.no_plate"))?;
    let bed = space::bed(&document, &workspace.machines, &document.plates[plate]);
    if bed.is_some_and(|bed| size > bed.into_iter().fold(0.0, f64::max)) {
        return Err(no_room());
    }
    let others: Vec<&Making> = others.collect();
    if let Some(bed) = bed.filter(|_| others.is_empty() && document.plates[plate].placements.is_empty()) {
        return Ok([bed[0] / 2.0, bed[1] / 2.0]);
    }
    for (index, other) in others.into_iter().enumerate() {
        let id = ObjectId(format!("a piece being made {index}"));
        document.objects.insert(id.clone(), stand_in(&id, other.wish.longest_side, other.width));
        document.plates[plate].placements.push(standing(&id, other.center));
    }
    let guest = ObjectId("the piece to make".to_owned());
    document.objects.insert(guest.clone(), stand_in(&guest, size, own.map(|(_, width)| width)));
    document.unplaced.push(standing(&guest, [0.0; 2]));
    let missing = MissingPlacements { object: guest, plate: Some(wish.plate.clone()), placements: 1 };
    match make_room(&document, &workspace.machines, &[missing], Some(&wish.plate), 0.0) {
        Ok((_, positions)) => {
            let place = positions.into_iter().flat_map(|own| own.transforms).next().ok_or_else(no_room)?;
            Ok([place.0[9], place.0[10]])
        }
        Err(RoomProblem::NoRoom(_)) => Err(no_room()),
        Err(RoomProblem::Layout(problem)) => Err(crate::tools::fill::refused(&problem)),
    }
}

fn stand_in(id: &ObjectId, size: f64, width: Option<[f64; 2]>) -> Object {
    let ([wide, deep], high) = (width.unwrap_or([size * USUAL_WIDTH; 2]).map(|side| (side / 2.0) as f32), size as f32);
    let corner = |corner: u32| [if corner & 1 == 0 { -wide } else { wide }, if corner & 2 == 0 { -deep } else { deep }, if corner & 4 == 0 { 0.0 } else { high }];
    let sides = [[0, 2, 3, 1], [4, 5, 7, 6], [0, 1, 5, 4], [2, 6, 7, 3], [0, 4, 6, 2], [1, 3, 7, 5]];
    let triangles = sides.into_iter().flat_map(|[a, b, c, d]| [[a, b, c], [a, c, d]]).collect();
    let part = Part {
        id: PartId(format!("{} part", id.0)),
        name: String::new(),
        kind: PartKind::Normal,
        mesh: Arc::new(Mesh { vertices: (0..8).map(corner).collect(), triangles }),
        paint: Arc::default(),
        transform: Transform::IDENTITY,
        color: None,
        overrides: Settings::new(),
        source: None,
    };
    Object { id: id.clone(), name: String::new(), color: ColorId(1), parts: vec![part], overrides: Settings::new(), reserved_colors: Default::default(), source: None }
}

fn standing(object: &ObjectId, center: [f64; 2]) -> Placement {
    let mut transform = Transform::IDENTITY;
    (transform.0[9], transform.0[10]) = (center[0], center[1]);
    Placement { id: PlacementId(object.0.clone()), object: object.clone(), transform, printable: true, color_map: [(ColorId(1), SlotIndex(0))].into() }
}

fn place(workspace: &mut Workspace, wish: ModelWish, picture: Picture, expected: Duration) -> Result<Step, Answer> {
    let center = room(workspace, &wish, None)?;
    let id = format!("m{}", workspace.next_making);
    workspace.next_making += 1;
    workspace.makings.retain(|making| making.wish.tab != wish.tab || making.wish.name != wish.name || making.look().failure.is_none());
    let now = Instant::now();
    let look = Look { stage: MakingStage::Waiting, behind: None, shape: None, began: now, left: Some((now, expected)), failure: None };
    workspace.makings.push(Making {
        id: id.clone(),
        wish,
        photo: picture.photo,
        center,
        width: None,
        picture: picture.bytes,
        source: PathBuf::new(),
        is_own_project: false,
        weak: None,
        look: Arc::new(Mutex::new(look)),
        stop: Arc::default(),
        is_stopped: Arc::default(),
    });
    Ok(make(workspace, &id))
}

fn hear(look: &Mutex<Look>, news: MakingNews, longest_side: f64, control: &Control) {
    let shape = match &news {
        MakingNews::Shape(bytes) => slicer_import::sketch(bytes, longest_side).ok().map(Arc::new),
        _ => None,
    };
    let mut look = locked(look);
    match news {
        MakingNews::Waiting { behind } => (look.stage, look.behind) = (MakingStage::Waiting, Some(behind)),
        MakingNews::Stage { stage, left } => {
            if look.stage == MakingStage::Waiting {
                look.began = Instant::now();
            }
            (look.stage, look.behind) = (stage, None);
            look.left = left.map(|left| (Instant::now(), left));
        }
        MakingNews::Shape(_) => look.shape = shape.or(look.shape.take()),
    }
    let words = match &look.behind {
        Some(behind) => say!("making.waiting_for", what = behind),
        None => look.stage.words(),
    };
    control.report(words, look.share());
}

fn make(workspace: &mut Workspace, id: &str) -> Step {
    let Some(making) = workspace.makings.iter().find(|making| making.id == id) else { return Step::Answer(fail!("cancelled")) };
    let generator = workspace.outside.generator.clone();
    let tab = workspace.tabs.iter().find(|tab| tab.id == making.wish.tab);
    let machine = tab.and_then(|tab| tab.editor.document().plates.iter().find(|plate| plate.id == making.wish.plate)?.machine.clone());
    let (id, wish, picture) = (making.id.clone(), making.wish.clone(), making.picture.clone());
    let photo = making.photo.clone();
    let (look, stop, is_stopped) = (making.look.clone(), making.stop.clone(), making.is_stopped.clone());
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            *locked(&stop) = Some(control.clone());
            if is_stopped.load(Ordering::Acquire) {
                control.cancel();
            }
            let result = generator.make(&picture, control, &mut |news| hear(&look, news, wish.longest_side, control)).map_err(Answer::from);
            let result = result.and_then(|bytes| {
                hear(&look, MakingNews::Stage { stage: MakingStage::Adding, left: Some(Duration::from_secs(5)) }, wish.longest_side, control);
                hear(&look, MakingNews::Shape(bytes.clone()), wish.longest_side, control);
                let (target, machines) = crate::project::printer_for(machine.as_ref()).ok_or_else(|| fail!("making.failed"))?;
                slicer_import::made(&wish.name, &bytes, wish.longest_side, Some(&photo), &slicer_import::Options::new(target, &machines)).map_err(|error| match error {
                    ImportError::Empty => fail!("making.nothing_found"),
                    other => fail!("making.failed").with("reason", other.to_string()),
                })
            });
            let result = if control.is_cancelled() { Err(fail!("cancelled")) } else { result };
            let weak = result.as_ref().ok().and_then(|imported| weakest(&imported.document, control));
            let since = Instant::now();
            Box::new(move |workspace: &mut Workspace| match result {
                Ok(imported) => {
                    workspace.makings.iter_mut().filter(|making| making.id == id).for_each(|making| making.weak = weak);
                    land(workspace, &id, Arc::new(imported), since)
                }
                Err(answer) => Step::Answer(ended(workspace, &id, answer)),
            }) as Finish
        }),
    }
}

fn ended(workspace: &mut Workspace, id: &str, answer: Answer) -> Answer {
    if answer.code() == "cancelled" {
        workspace.makings.retain(|making| making.id != id);
    } else if let Some(making) = workspace.makings.iter().find(|making| making.id == id) {
        locked(&making.look).failure = answer.data["message"].as_str().map(str::to_owned).or(Some(String::new()));
    }
    answer
}

fn landing(workspace: &mut Workspace, position: usize, wish: &ModelWish, center: [f64; 2], document: &Document, is_on_new_plate: bool) -> Result<Ready, Answer> {
    let before = workspace.tabs[position].editor.document().clone();
    let revision = workspace.tabs[position].editor.revision();
    let known = before.plates.iter().find(|plate| plate.id == wish.plate).or(before.plates.first()).ok_or_else(|| fail!("last_plate"))?.clone();
    let is_same_plate = known.id == wish.plate && !is_on_new_plate;
    let Workspace { tabs, machines, measures, .. } = &mut *workspace;
    let mut compiler = Compiler::new(&mut tabs[position], machines, measures, wish.label.clone(), revision);
    compiler.origin = wish.origin;
    let plate = if is_on_new_plate {
        let settings = Box::new(known.settings.clone());
        compiler.push(Command::AddPlate { name: Some(NEW_PLATE.to_owned()), at: None, label: wish.name.clone(), machine: known.machine.clone(), settings });
        NEW_PLATE.to_owned()
    } else {
        compiler.tab.aliases.plate(&known.id)
    };
    compiler.import(&json!({"plate": plate}), document)?;
    if before.objects.is_empty() && !is_on_new_plate {
        compiler.push(Command::RemoveUnusedColors { plate: plate_target(&known.id) });
    }
    fill_purge(&mut compiler)?;
    let plain = compiler.commands.clone();
    if is_same_plate && !plain.iter().any(|command| matches!(command, Command::SetTransforms { .. })) {
        for command in &mut compiler.commands {
            if let Command::AddPiece { transform, .. } = command {
                (transform.0[9], transform.0[10]) = (center[0], center[1]);
            }
        }
    }
    let draft = compiler.attempt().ok();
    let commands = std::mem::replace(&mut compiler.commands, plain.clone());
    let notes = std::mem::take(&mut compiler.notes);
    let is_clear = draft.is_some_and(|draft| {
        let own = draft.document.plates.iter().find(|plate| plate.id == known.id);
        let old = space::troubles(&before, machines, measures, &known);
        own.is_some_and(|own| space::troubles(&draft.document, machines, measures, own).is_subset(&old))
    });
    let commands = if is_clear { commands } else { plain };
    Ok(Ready { commands, base: revision, label: wish.label.clone(), prices: Vec::new(), names: Vec::new(), notes, printers: Vec::new(), replaced: Vec::new(), models: Vec::new(), is_placed: false })
}

fn land(workspace: &mut Workspace, id: &str, imported: Arc<Imported>, since: Instant) -> Step {
    let Some(making) = workspace.makings.iter().find(|making| making.id == id && !making.is_stopped.load(Ordering::Acquire)) else {
        return Step::Answer(ended(workspace, id, fail!("cancelled")));
    };
    let (wish, center, began, weak) = (making.wish.clone(), making.center, making.look().began, making.weak);
    let Some(position) = workspace.tabs.iter().position(|tab| tab.id == wish.tab) else {
        return Step::Answer(ended(workspace, id, fail!("cancelled")));
    };
    let found = landing(workspace, position, &wish, center, &imported.document, false)
        .or_else(|_| landing(workspace, position, &wish, center, &imported.document, true));
    let ready = match found {
        Ok(found) => found,
        Err(answer) => return Step::Answer(ended(workspace, id, answer)),
    };
    let old: Vec<PlacementId> = placed(workspace.tabs[position].editor.document());
    let step = if wish.origin == Origin::Claude {
        commit(workspace, position, ready)
    } else {
        let batch = Batch::new(wish.origin, ready.label, ready.commands).based_on(ready.base);
        match workspace.run(&wish.tab, batch) {
            Some(Ok(_)) => Step::done(),
            Some(Err(error)) if matches!(*error.kind, ErrorKind::PersonBusy { .. }) => Step::Busy(fail!("person_busy")),
            _ => Step::Answer(fail!("making.failed")),
        }
    };
    let answer = match step {
        Step::Busy(answer) if since.elapsed() > LONGEST_HOLD => answer,
        Step::Busy(_) => return land_later(id.to_owned(), imported, since),
        Step::Answer(answer) => answer,
        other => return other,
    };
    if answer.failed {
        return Step::Answer(ended(workspace, id, answer));
    }
    let new: Vec<PlacementId> = placed(workspace.tabs[position].editor.document()).into_iter().filter(|piece| !old.contains(piece)).collect();
    let took = began.elapsed();
    workspace.makings.retain(|making| making.id != id);
    workspace.made.push(Made { id: id.to_owned(), tab: wish.tab, name: wish.name, pieces: new, took, weak });
    let most = workspace.made.len().saturating_sub(MOST_MADE);
    workspace.made.drain(..most);
    let size = imported.report.size.map(crate::tools::round);
    Step::Answer(answer.with("size_mm", json!(size)).with("took_seconds", took.as_secs()).with("weakest_spot", weak.map_or(Value::Null, |weak| json!({"kind": if weak.is_neck { "neck" } else { "joint" }, "width_mm": crate::tools::round(weak.width), "needs_mm": crate::tools::round(weak.needed)}))).with("next", if weak.is_some() { REINFORCE_FIRST } else { LOOK_FIRST }))
}

fn placed(document: &Document) -> Vec<PlacementId> {
    document.plates.iter().flat_map(|plate| &plate.placements).map(|placement| placement.id.clone()).collect()
}

fn land_later(id: String, imported: Arc<Imported>, since: Instant) -> Step {
    Step::Work {
        blocks: false,
        run: Box::new(move |control| {
            std::thread::sleep(TRY_AGAIN);
            if control.is_cancelled() {
                return Box::new(move |workspace: &mut Workspace| Step::Answer(ended(workspace, &id, fail!("cancelled")))) as Finish;
            }
            Box::new(move |workspace: &mut Workspace| land(workspace, &id, imported, since)) as Finish
        }),
    }
}

impl Workspace {
    pub fn generator(&self) -> Arc<dyn Generator> {
        self.outside.generator.clone()
    }

    pub fn makings(&self) -> &[Making] {
        &self.makings
    }

    pub(crate) fn fit_makings(&mut self) {
        let is_new = |making: &&Making| making.width.is_none() && locked(&making.look).shape.is_some();
        while let Some(making) = self.makings.iter().find(is_new) {
            let (id, wish) = (making.id.clone(), making.wish.clone());
            let width = making.look().shape.map_or([wish.longest_side; 2], |shape| {
                [0, 1].map(|axis| 2.0 * shape.vertices.iter().map(|vertex| f64::from(vertex[axis].abs())).fold(0.0, f64::max))
            });
            let center = room(self, &wish, Some((&id, width))).ok();
            for making in self.makings.iter_mut().filter(|making| making.id == id) {
                making.width = Some(width);
                making.center = center.unwrap_or(making.center);
            }
        }
    }

    pub fn take_made(&mut self) -> Vec<Made> {
        std::mem::take(&mut self.made)
    }

    pub fn take_never_begun(&mut self) -> Vec<String> {
        std::mem::take(&mut self.never_begun)
    }

    pub(crate) fn note_never_begun(&mut self, answer: &Answer) {
        let message = answer.data["message"].as_str().unwrap_or_default();
        let is_shown = self.makings.iter().any(|making| locked(&making.look).failure.as_deref() == Some(message));
        if answer.failed && answer.code() != "cancelled" && !is_shown && self.never_begun.len() < MOST_MADE {
            self.never_begun.push(message.to_owned());
        }
    }

    pub fn stop_making(&mut self, id: &str) {
        self.makings.iter().filter(|making| making.id == id).for_each(Making::stop);
        self.makings.retain(|making| making.id != id);
    }

    pub(crate) fn stop_makings_of(&mut self, tab: &str) {
        self.makings.iter().filter(|making| making.wish.tab == tab).for_each(Making::stop);
        self.makings.retain(|making| making.wish.tab != tab);
    }

    pub(crate) fn make_again(&mut self, id: &str) -> Step {
        let Some(position) = self.makings.iter().position(|making| making.id == id && making.look().failure.is_some()) else {
            return Step::Answer(fail!("cancelled"));
        };
        let generator = self.outside.generator.clone();
        let making = &mut self.makings[position];
        (making.stop, making.is_stopped) = Default::default();
        let now = Instant::now();
        *locked(&making.look) = Look { stage: MakingStage::Waiting, behind: None, shape: None, began: now, left: None, failure: None };
        let id = id.to_owned();
        Step::Work {
            blocks: false,
            run: Box::new(move |_| {
                let ready = generator.ready().map_err(Answer::from);
                Box::new(move |workspace: &mut Workspace| match ready {
                    Ok(_) => make(workspace, &id),
                    Err(answer) => Step::Answer(ended(workspace, &id, answer)),
                }) as Finish
            }),
        }
    }
}
