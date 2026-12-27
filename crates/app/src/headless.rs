use std::cell::RefCell;
use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use eframe::egui;

use slicer_generator::PhotoModels;
use slicer_links::{Argument, argument};
use slicer_mcp::{
    Address, Alone, Bridge, Claim, Desk, Folders, Nicknames, Options, Outside, Patience, Prices, PrintLog, Server, Starter, Waiting, Workspace, claim, default_machines,
    hand_over,
};
use slicer_view::picture::Painter;

use crate::app::App;
use crate::slicing::OwnSlicing;

const UNTIL_IDLE: &str = "--until-idle";
const LONGEST_IDLE: Duration = Duration::from_secs(20);
const FOLDERS: [&str; 3] = ["Downloads", "Documents", "Desktop"];

pub fn files(arguments: &[OsString]) -> Vec<PathBuf> {
    let given = arguments.iter().filter(|argument| !argument.to_string_lossy().starts_with("--"));
    let files = given.filter_map(|given| if let Argument::File(file) = argument(given) { Some(file) } else { None });
    files.map(|file| std::path::absolute(&file).unwrap_or(file)).collect()
}

pub fn links(arguments: &[OsString]) -> Vec<String> {
    arguments.iter().filter_map(|given| if let Argument::Link(link) = argument(given) { Some(link) } else { None }).collect()
}

pub fn slicing(painter: &Arc<Painter>, has_fake_engine: bool) -> Arc<OwnSlicing> {
    Arc::new(OwnSlicing::new(Arc::clone(painter), default_machines(), has_fake_engine))
}

pub fn workspace(painter: &Arc<Painter>, slicing: &Arc<OwnSlicing>) -> std::io::Result<Workspace> {
    let prices = Prices::standard_path().ok_or_else(|| std::io::Error::other("no home folder"))?;
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let folders = Folders::new(FOLDERS.map(|folder| home.join(folder)).into_iter().filter(|folder| folder.is_dir())).with_nicknames(Nicknames::standard());
    let outside = Outside { pictures: Arc::clone(painter) as _, slicing: Arc::clone(slicing) as _, generator: Arc::new(PhotoModels::through_the_helper()), ..Outside::default() };
    let mut workspace = Workspace::new(Options { machines: default_machines(), prices, folders, outside })?;
    if let Some(log) = PrintLog::standard() {
        workspace.keep_prints(log);
    }
    Ok(workspace)
}

pub fn recovery_folder() -> Option<PathBuf> {
    let own = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/share")))?;
    Some(base.join("3dy/recovery"))
}

pub fn keep_recovery(desk: &mut Desk) {
    let Some(folder) = recovery_folder() else { return };
    if let Err(error) = desk.workspace_mut().keep_recovery(folder) {
        eprintln!("unsaved work cannot be protected: {error}");
    }
}

pub fn watch_files(desk: &mut Desk) {
    let watching = match slicer_guard::Watching::start() {
        Ok(watching) => Arc::new(watching),
        Err(error) => return eprintln!("changes by other programs are not followed: {error}"),
    };
    let following = Arc::clone(&watching);
    let report = desk.watch(Box::new(move |files| {
        if let Err(error) = following.follow(files) {
            eprintln!("files are not followed: {error}");
        }
    }));
    std::thread::spawn(move || std::iter::from_fn(|| watching.next()).for_each(report));
}

pub fn left_folder() -> Option<PathBuf> {
    Some(recovery_folder()?.with_file_name("left"))
}

pub fn take_what_was_left(desk: &mut Desk) {
    let Some(folder) = left_folder() else { return };
    if let Err(error) = desk.workspace_mut().take_what_was_left(&folder) {
        eprintln!("the files of the session before were not opened: {error}");
    }
}

pub fn connect(arguments: &[OsString]) -> Result<(), Box<dyn Error>> {
    let is_headless = arguments.iter().any(|argument| argument == "--headless");
    let arguments = if is_headless { vec!["serve".into(), UNTIL_IDLE.into()] } else { Vec::new() };
    let starter = Starter { program: slicer_guard::installed_program()?, arguments };
    let bridge = Bridge { address: Address::standard()?, starter: Some(starter) };
    Ok(bridge.run(std::io::stdin(), std::io::stdout(), Waiting::default())?)
}

pub fn serve(arguments: &[OsString]) -> Result<(), Box<dyn Error>> {
    let address = Address::standard()?;
    let files = files(arguments);
    let Claim::First(owner) = claim(&address)? else {
        hand_over(&address, &files, &links(arguments), None, false)?;
        return Ok(());
    };
    crate::protection::protect(&files, false)?;
    let screen: Arc<Mutex<Option<egui::Context>>> = Arc::default();
    let shown = Arc::clone(&screen);
    let wake = move || {
        if let Some(ctx) = &*shown.lock().unwrap_or_else(PoisonError::into_inner) {
            ctx.request_repaint();
        }
    };
    let (server, inbox) = Server::new(Arc::new(wake));
    let painter = Arc::new(Painter::new(default_machines()));
    let has_fake_engine = crate::remote::IS_AVAILABLE && std::env::var_os("SLICER_FAKE_ENGINE").is_some();
    let slicing = slicing(&painter, has_fake_engine);
    let mut desk = Desk::new(workspace(&painter, &slicing)?, inbox, Patience::default());
    desk.without_window();
    keep_recovery(&mut desk);
    take_what_was_left(&mut desk);
    watch_files(&mut desk);
    files.into_iter().for_each(|file| desk.open(file));
    server.listen(owner)?;
    let idle = arguments.iter().any(|argument| argument == UNTIL_IDLE).then_some(LONGEST_IDLE);
    loop {
        let is_wanted_elsewhere = match desk.serve_alone(idle) {
            Alone::Idle => return Ok(()),
            Alone::Elsewhere => true,
            Alone::WindowWanted => match crate::display::reachable() {
                Err(error) => desk.window_failed(&error.to_string()),
                Ok(()) => {
                    let place = Rc::new(RefCell::new(Some(desk)));
                    let ended = become_window(&place, &screen, &painter, &slicing);
                    let Some(kept) = place.take() else { return ended };
                    desk = kept;
                    *screen.lock().unwrap_or_else(PoisonError::into_inner) = None;
                    desk.window_failed(&ended.err().map_or_else(|| crate::NO_GRAPHICS.to_owned(), |error| error.to_string()))
                }
            },
        };
        if is_wanted_elsewhere {
            let folder = left_folder().ok_or("no home folder")?;
            match desk.leave(&folder) {
                Ok(()) => return Ok(()),
                Err(error) => eprintln!("the session goes on, its files could not be kept: {error}"),
            }
        }
    }
}

fn become_window(place: &Rc<RefCell<Option<Desk>>>, screen: &Mutex<Option<egui::Context>>, painter: &Arc<Painter>, slicing: &Arc<OwnSlicing>) -> Result<(), Box<dyn Error>> {
    let launches = crate::Launches::default();
    let is_asked_by_person = place.borrow().as_ref().is_some_and(Desk::is_asked_by_person);
    crate::show_window(&launches, is_asked_by_person, |creation| {
        if creation.wgpu_render_state.is_none() {
            return Err(crate::NO_GRAPHICS.into());
        }
        let mut desk = place.take().ok_or(crate::NO_GRAPHICS)?;
        *screen.lock().unwrap_or_else(PoisonError::into_inner) = Some(creation.egui_ctx.clone());
        desk.window_is_open();
        let app = App::new(creation, desk, default_machines(), Arc::clone(painter), Arc::clone(slicing), Arc::clone(&launches), false);
        app.ok_or_else(|| crate::NO_GRAPHICS.into())
    })
}
