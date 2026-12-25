use std::io::Read;
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;

use eframe::egui::{self, Pos2, pos2};
use wayland_client::protocol::wl_callback::{self, WlCallback};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::{DndAction, WlDataDeviceManager};
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_registry::{self, WlRegistry};
use wayland_client::protocol::wl_seat::{self, WlSeat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum, event_created_child};

use crate::dropping::{is_ours, paths_in};

const KIND: &str = "text/uri-list";
const LONGEST_LIST: u64 = 1 << 20;
const FINISH_SINCE: u32 = 3;

#[derive(Debug, PartialEq)]
pub enum Heard {
    Over(Pos2),
    Left,
    Dropped(Pos2, Vec<PathBuf>),
}

#[derive(Default)]
struct Progress {
    files: Option<Vec<PathBuf>>,
    is_dropped: bool,
    is_done: bool,
    has_action: bool,
    at: Pos2,
}

struct Drag {
    offer: WlDataOffer,
    progress: Arc<Mutex<Progress>>,
}

struct State {
    manager: Option<WlDataDeviceManager>,
    seats: Vec<(u32, WlSeat, Option<WlDataDevice>)>,
    kinds: Vec<(WlDataOffer, Vec<String>)>,
    drag: Option<Drag>,
    heard: Sender<Heard>,
    ctx: egui::Context,
}

pub struct Listener {
    connection: Connection,
    queue: QueueHandle<State>,
    is_stopped: Arc<AtomicBool>,
    heard: Receiver<Heard>,
    thread: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn start(connection: Connection, ctx: egui::Context) -> Result<Self, String> {
        let mut events: EventQueue<State> = connection.new_event_queue();
        let queue = events.handle();
        connection.display().get_registry(&queue, ());
        let (sender, heard) = channel();
        let mut state = State { manager: None, seats: Vec::new(), kinds: Vec::new(), drag: None, heard: sender, ctx };
        let is_stopped = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&is_stopped);
        let work = move || {
            while !stopped.load(Ordering::Acquire) {
                if let Err(error) = events.blocking_dispatch(&mut state) {
                    eprintln!("no longer listening for dropped files: {error}");
                    break;
                }
            }
            state.end();
        };
        let thread = std::thread::Builder::new().name("dropped files".to_owned()).spawn(work).map_err(|error| error.to_string())?;
        Ok(Self { connection, queue, is_stopped, heard, thread: Some(thread) })
    }

    pub fn heard(&self) -> Vec<Heard> {
        self.heard.try_iter().collect()
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.is_stopped.store(true, Ordering::Release);
        self.connection.display().sync(&self.queue, ());
        let is_told = self.connection.flush().is_ok();
        if let Some(thread) = self.thread.take().filter(|thread| is_told || thread.is_finished()) {
            let _ = thread.join();
        }
    }
}

fn settle(progress: &mut Progress, offer: &WlDataOffer, heard: &Sender<Heard>) {
    if !progress.is_dropped || progress.is_done {
        return;
    }
    let Some(files) = progress.files.take() else { return };
    progress.is_done = true;
    if progress.has_action && offer.version() >= FINISH_SINCE {
        offer.finish();
    }
    offer.destroy();
    let _ = heard.send(Heard::Dropped(progress.at, files));
}

impl Drag {
    fn progress(&self) -> std::sync::MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, serial: u32, heard: &Sender<Heard>, connection: &Connection, ctx: &egui::Context) -> std::io::Result<()> {
        let (reader, writer) = std::io::pipe()?;
        self.offer.receive(KIND.to_owned(), writer.as_fd());
        let _ = connection.flush();
        drop(writer);
        let (offer, progress, heard, connection, ctx) = (self.offer.clone(), Arc::clone(&self.progress), heard.clone(), connection.clone(), ctx.clone());
        std::thread::Builder::new().name("list of dropped files".to_owned()).spawn(move || {
            let mut list = Vec::new();
            let is_read = reader.take(LONGEST_LIST).read_to_end(&mut list).is_ok();
            let files: Vec<PathBuf> = if is_read { paths_in(&String::from_utf8_lossy(&list)) } else { Vec::new() };
            let mut progress = progress.lock().unwrap_or_else(PoisonError::into_inner);
            if progress.is_done {
                return;
            }
            if !files.iter().any(|path| is_ours(path)) && !progress.is_dropped {
                offer.accept(serial, None);
                if offer.version() >= FINISH_SINCE {
                    offer.set_actions(DndAction::None, DndAction::None);
                }
                let _ = heard.send(Heard::Left);
            }
            progress.files = Some(files);
            settle(&mut progress, &offer, &heard);
            let _ = connection.flush();
            ctx.request_repaint();
        })?;
        Ok(())
    }
}

impl State {
    fn tell(&self, heard: Heard) {
        let _ = self.heard.send(heard);
        self.ctx.request_repaint();
    }

    fn connect(&mut self, queue: &QueueHandle<Self>) {
        let Some(manager) = &self.manager else { return };
        for (_, seat, device) in self.seats.iter_mut().filter(|(_, _, device)| device.is_none()) {
            *device = Some(manager.get_data_device(seat, queue, ()));
        }
    }

    fn forget(&mut self) {
        let Some(drag) = self.drag.take() else { return };
        let mut progress = drag.progress();
        if !progress.is_done && !progress.is_dropped {
            progress.is_done = true;
            drag.offer.destroy();
        }
    }

    fn end(mut self) {
        self.forget();
        for device in self.seats.iter().filter_map(|(_, _, device)| device.as_ref()).filter(|device| device.version() >= 2) {
            device.release();
        }
    }

    fn enter(&mut self, serial: u32, at: Pos2, offer: WlDataOffer, connection: &Connection) {
        self.forget();
        let kinds = self.kinds.iter().position(|(known, _)| *known == offer).map(|known| self.kinds.swap_remove(known).1).unwrap_or_default();
        if !kinds.iter().any(|kind| kind == KIND) {
            offer.accept(serial, None);
            offer.destroy();
            return;
        }
        offer.accept(serial, Some(KIND.to_owned()));
        if offer.version() >= FINISH_SINCE {
            offer.set_actions(DndAction::Copy, DndAction::Copy);
        }
        let drag = Drag { offer, progress: Arc::new(Mutex::new(Progress { at, ..Progress::default() })) };
        if let Err(error) = drag.read(serial, &self.heard, connection, &self.ctx) {
            eprintln!("the dragged files cannot be read: {error}");
        }
        self.drag = Some(drag);
        self.tell(Heard::Over(at));
    }
}

impl Dispatch<WlRegistry, ()> for State {
    fn event(state: &mut Self, registry: &WlRegistry, event: wl_registry::Event, _: &(), _: &Connection, queue: &QueueHandle<Self>) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == WlDataDeviceManager::interface().name && state.manager.is_none() => {
                state.manager = Some(registry.bind(name, version.min(FINISH_SINCE), queue, ()));
            }
            wl_registry::Event::Global { name, interface, .. } if interface == WlSeat::interface().name => {
                state.seats.push((name, registry.bind(name, 1, queue, ()), None));
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.seats.retain(|(known, _, device)| {
                    if let Some(device) = device.as_ref().filter(|device| *known == name && device.version() >= 2) {
                        device.release();
                    }
                    *known != name
                });
            }
            _ => {}
        }
        state.connect(queue);
    }
}

impl Dispatch<WlDataDevice, ()> for State {
    fn event(state: &mut Self, _: &WlDataDevice, event: wl_data_device::Event, _: &(), connection: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_device::Event::DataOffer { id } => state.kinds.push((id, Vec::new())),
            wl_data_device::Event::Enter { serial, x, y, id: Some(offer), .. } => state.enter(serial, pos2(x as f32, y as f32), offer, connection),
            wl_data_device::Event::Motion { x, y, .. } => {
                let Some(drag) = &state.drag else { return };
                let at = pos2(x as f32, y as f32);
                let mut progress = drag.progress();
                progress.at = at;
                let is_refused = progress.files.as_ref().is_some_and(|files| !files.iter().any(|path| is_ours(path)));
                drop(progress);
                if !is_refused {
                    state.tell(Heard::Over(at));
                }
            }
            wl_data_device::Event::Leave => {
                state.forget();
                state.tell(Heard::Left);
            }
            wl_data_device::Event::Drop => {
                if let Some(drag) = state.drag.take() {
                    let mut progress = drag.progress();
                    progress.is_dropped = true;
                    settle(&mut progress, &drag.offer, &state.heard);
                }
                state.ctx.request_repaint();
            }
            wl_data_device::Event::Selection { id: Some(offer) } => {
                state.kinds.retain(|(known, _)| *known != offer);
                offer.destroy();
            }
            _ => {}
        }
    }

    event_created_child!(State, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for State {
    fn event(state: &mut Self, offer: &WlDataOffer, event: wl_data_offer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match event {
            wl_data_offer::Event::Offer { mime_type } => {
                const MOST: usize = 200;
                if let Some((_, kinds)) = state.kinds.iter_mut().find(|(known, _)| known == offer).filter(|(_, kinds)| kinds.len() < MOST) {
                    kinds.push(mime_type);
                }
            }
            wl_data_offer::Event::Action { dnd_action } => {
                if let Some(drag) = state.drag.as_ref().filter(|drag| drag.offer == *offer) {
                    drag.progress().has_action = matches!(dnd_action, WEnum::Value(action) if !action.is_empty());
                }
            }
            _ => {}
        }
    }
}

macro_rules! quiet {
    ($($kind:ty => $event:ty),*) => {
        $(impl Dispatch<$kind, ()> for State {
            fn event(_: &mut Self, _: &$kind, _: $event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        })*
    };
}

quiet!(WlSeat => wl_seat::Event, WlCallback => wl_callback::Event, WlDataDeviceManager => wayland_client::protocol::wl_data_device_manager::Event);
