#![cfg_attr(all(windows, not(feature = "commands")), windows_subsystem = "windows")]

mod adding;
mod ahead;
mod apart;
mod arriving;
mod app;
mod canvas;
mod check;
mod color;
mod commands;
mod compare;
mod courier;
mod denser;
mod dialogs;
mod direct;
#[cfg_attr(not(target_os = "linux"), path = "plain_display.rs")]
mod display;
mod drawer;
mod dropping;
mod edits;
mod files;
mod gpu;
mod headless;
mod known;
mod layers;
#[cfg_attr(not(target_os = "linux"), path = "plain_listener.rs")]
mod listener;
mod live;
mod loose;
mod making;
mod mine;
mod navigation;
mod notices;
mod organize;
mod oversize;
mod painting;
mod preferences;
mod presence;
mod unit_price;
#[cfg_attr(not(target_os = "linux"), path = "web_elsewhere.rs")]
mod web;
mod price;
mod print;
mod progress;
mod protection;
mod refreshing;
mod remote;
mod replacing;
mod report;
mod settings;
mod shaping;
mod showing;
mod slicing;
mod start;
mod stored;
mod telling;
mod text;
mod theme;
mod workbench;

use std::error::Error;
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use eframe::{egui, egui_wgpu, wgpu};
use slicer_mcp::{Address, Claim, Desk, Handed, Launch, Owner, Patience, Server, claim, my_machines, hand_over};
use slicer_view::picture::Painter;

const APPLICATION_ID: &str = "io.github.celso_alexandre.threedy";

fn triangle_numbers(adapter: &wgpu::Adapter) -> wgpu::Features {
    let is_refused = adapter.get_info().backend == wgpu::Backend::Dx12 || remote::IS_AVAILABLE && std::env::var_os("THREEDY_LOOK_UP_CORNERS").is_some();
    if is_refused { wgpu::Features::empty() } else { adapter.features() & wgpu::Features::PRIMITIVE_INDEX }
}

fn graphics() -> egui_wgpu::WgpuSetup {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.device_descriptor = Arc::new(|adapter| {
        let wanted = wgpu::Limits { max_texture_dimension_2d: 8192, ..wgpu::Limits::default() };
        wgpu::DeviceDescriptor {
            required_features: triangle_numbers(adapter) | adapter.features() & wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF,
            required_limits: wanted.or_worse_values_from(&adapter.limits()),
            memory_hints: wgpu::MemoryHints::MemoryUsage,
            ..Default::default()
        }
    });
    egui_wgpu::WgpuSetup::CreateNew(setup)
}

#[cfg(target_os = "linux")]
const MEMORY_LIMITS: [(&str, &str); 3] = [("MALLOC_ARENA_MAX", "2"), ("MALLOC_TRIM_THRESHOLD_", "1000000"), ("MALLOC_MMAP_THRESHOLD_", "262144")];

#[cfg(target_os = "linux")]
const GRAPHICS_CACHES: [&str; 2] = ["MESA_SHADER_CACHE_DIR", "__GL_SHADER_DISK_CACHE_PATH"];

#[cfg(not(target_os = "linux"))]
fn limit_memory(_: &[OsString]) {}

#[cfg(target_os = "linux")]
fn limit_memory(arguments: &[OsString]) {
    use std::os::unix::process::CommandExt;
    if std::env::var_os(MEMORY_LIMITS[0].0).is_some() {
        return;
    }
    let cache = protection::graphics_cache();
    let graphics = GRAPHICS_CACHES.into_iter().filter_map(|name| Some((name, cache.clone()?)));
    if let Ok(program) = std::env::current_exe() {
        let error = std::process::Command::new(program).args(arguments).envs(MEMORY_LIMITS).envs(graphics).exec();
        eprintln!("memory limits not set: {error}");
    }
}

fn main() -> ExitCode {
    #[cfg(not(target_os = "linux"))]
    {
        slicer_guard::use_folders_of_this_system();
        slicer_language::told_by_the_system(slicer_guard::language());
    }
    let arguments: Vec<OsString> = std::env::args_os().skip(1).collect();
    slicer_language::start(preferences::Preferences::standard().language());
    mine::look_for_first_start();
    let is_asked = |names: [&str; 2]| arguments.first().is_some_and(|word| names.iter().any(|name| word == name));
    if is_asked(["--help", "-h"]) {
        println!("{}", text::text("command_line.help").replace("\\n", "\n"));
        return ExitCode::SUCCESS;
    }
    if is_asked(["--version", "-V"]) {
        println!("{}", text::fill("command_line.version", &[("version", env!("CARGO_PKG_VERSION"))]));
        return ExitCode::SUCCESS;
    }
    if arguments.first().is_some_and(|word| word == "helper") {
        return helper();
    }
    if arguments.first().is_some_and(|word| word == courier::ROLE) {
        use slicer_guard::AsOwn;
        let served = std::io::stdin().as_own().try_clone_to_owned().map_err(Into::into).and_then(courier::serve);
        return match served {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("links: {error}");
                ExitCode::FAILURE
            }
        };
    }
    #[cfg(windows)]
    if is_asked(["forget", "forget"]) {
        return courier::forget();
    }
    #[cfg(windows)]
    if !slicer_guard::is_inside() && !arguments.first().is_some_and(|word| word == "mcp" || word == "compare") {
        return protection::run_inside(&arguments);
    }
    limit_memory(&arguments);
    let result = match arguments.first().and_then(|word| word.to_str()) {
        Some("mcp") => headless::connect(&arguments[1..]),
        Some("compare") => compare::run(&arguments[1..]),
        Some("serve") => headless::serve(&arguments[1..]),
        _ => window(&arguments),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

fn helper() -> ExitCode {
    use slicer_guard::AsOwn;
    let served = std::io::stdin().as_own().try_clone_to_owned().and_then(|link| slicer_guard::serve(link, Box::new(courier::OutsideWork)));
    match served {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("helper: {error}");
            ExitCode::FAILURE
        }
    }
}

pub type Launches = Arc<Mutex<Vec<(Instant, Launch)>>>;

fn become_first(address: &Address, files: &[PathBuf], links: &[String]) -> std::io::Result<Option<Owner>> {
    const PATIENCE: Duration = Duration::from_secs(15);
    let activation = std::env::var("XDG_ACTIVATION_TOKEN").ok();
    let mut start = Instant::now();
    loop {
        if let Claim::First(owner) = claim(address)? {
            return Ok(Some(owner));
        }
        let handed = address.connect().and_then(|_| hand_over(address, files, links, activation.as_deref(), true));
        match handed {
            Ok(Handed::TakeOver) => {
                start = Instant::now();
                std::thread::sleep(Duration::from_millis(40));
            }
            Ok(Handed::Shown { refused }) => {
                refused.iter().for_each(|refused| eprintln!("{refused}"));
                return Ok(None);
            }
            Err(error) if start.elapsed() > PATIENCE => return Err(error),
            Err(_) => std::thread::sleep(Duration::from_millis(40)),
        }
    }
}

pub const NO_GRAPHICS: &str = "no graphics device";
const LATE: Duration = Duration::from_millis(1500);

fn reopen_late(launches: &Launches) -> std::io::Result<()> {
    let launches = launches.lock().unwrap_or_else(PoisonError::into_inner);
    let late = launches.iter().filter(|(at, _)| at.elapsed() < LATE);
    let late: Vec<&Launch> = late.map(|(_, launch)| launch).collect();
    let files: Vec<PathBuf> = late.iter().flat_map(|launch| launch.files.clone()).collect();
    let links: Vec<String> = late.iter().flat_map(|launch| launch.links.clone()).collect();
    if !files.is_empty() || !links.is_empty() {
        slicer_guard::reopen(&files, &links)?;
    }
    Ok(())
}

pub type Creation<'a> = &'a eframe::CreationContext<'a>;
pub type Failure = Box<dyn Error + Send + Sync>;

const USUAL_SIZE: [f32; 2] = [1440.0, 860.0];
const AROUND: [f32; 2] = [40.0, 60.0];

fn fills_the_screen(room: Option<[f32; 2]>) -> bool {
    room.is_some_and(|room| room[0] < USUAL_SIZE[0] + AROUND[0] || room[1] < USUAL_SIZE[1] + AROUND[1])
}

#[cfg(target_os = "linux")]
fn first_room() -> Option<[f32; 2]> {
    None
}

#[cfg(not(target_os = "linux"))]
fn first_room() -> Option<[f32; 2]> {
    slicer_guard::room_on_screen()
}

pub fn show_window(launches: &Launches, takes_focus: bool, start: impl FnOnce(Creation) -> Result<app::App, Failure>) -> Result<(), Box<dyn Error>> {
    let room = first_room();
    let mut viewport = egui::ViewportBuilder::default()
        .with_app_id(APPLICATION_ID)
        .with_active(takes_focus)
        .with_title(text::text("app.title"))
        .with_inner_size(USUAL_SIZE)
        .with_maximized(fills_the_screen(room))
        .with_min_inner_size([1000.0, 640.0]);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/icon-128.png")) {
        viewport = viewport.with_icon(icon);
    }
    let mut options = eframe::NativeOptions { viewport, ..Default::default() };
    options.wgpu_options.wgpu_setup = graphics();
    let start = move |creation: &eframe::CreationContext| start(creation).map(|app| Box::new(app) as Box<dyn eframe::App>);
    eframe::run_native(APPLICATION_ID, options, Box::new(start))?;
    reopen_late(launches)?;
    Ok(())
}

fn window(arguments: &[OsString]) -> Result<(), Box<dyn Error>> {
    let listen = remote::IS_AVAILABLE && arguments.iter().any(|argument| argument == "--commands");
    let (files, links) = (headless::files(arguments), headless::links(arguments));
    let address = Address::standard()?;
    #[cfg(windows)]
    slicer_guard::start(&files)?;
    let Some(owner) = become_first(&address, &files, &links)? else { return Ok(()) };
    protection::protect(&files, listen)?;
    let launches = Launches::default();
    let known = Arc::clone(&launches);
    show_window(&launches, true, move |creation| {
        let ctx = creation.egui_ctx.clone();
        let (server, inbox) = Server::new(Arc::new(move || ctx.request_repaint()));
        let painter = Arc::new(Painter::new(my_machines()));
        let slicing = headless::slicing(&painter, listen && std::env::var_os("SLICER_FAKE_ENGINE").is_some());
        let mut desk = Desk::new(headless::workspace(&painter, &slicing)?, inbox, Patience::default());
        headless::keep_recovery(&mut desk);
        headless::take_what_was_left(&mut desk);
        headless::watch_files(&mut desk);
        desk.window_is_open();
        files.into_iter().for_each(|file| desk.open(file));
        let mut app = app::App::new(creation, desk, my_machines(), painter, slicing, known, listen).ok_or(NO_GRAPHICS)?;
        links.iter().for_each(|link| app.accept_link(link));
        app.ask_for_printers(&creation.egui_ctx);
        server.listen(owner)?;
        Ok(app)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_that_does_not_fit_fills_the_screen() {
        assert!(fills_the_screen(Some([1280.0, 752.0])) && fills_the_screen(Some([1920.0, 900.0])) && fills_the_screen(Some([1440.0, 1040.0])));
        assert!(!fills_the_screen(Some([1920.0, 1040.0])) && !fills_the_screen(None));
    }
}
