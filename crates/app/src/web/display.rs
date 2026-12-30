use std::collections::VecDeque;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::Arc;

use smithay::backend::allocator::{Format, dmabuf::Dmabuf};
use smithay::input::keyboard::{FilterResult, KeyboardHandle, Keycode};
use smithay::input::pointer::{AxisFrame, ButtonEvent, CursorIcon, CursorImageStatus, MotionEvent, PointerHandle};
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State as Toplevel;
use smithay::reexports::wayland_server::backend::{ClientData, ClientId, DisconnectReason};
use smithay::reexports::wayland_server::protocol::{wl_buffer::WlBuffer, wl_callback::WlCallback, wl_seat::WlSeat, wl_surface::WlSurface};
use smithay::reexports::wayland_server::{Client, Display, DisplayHandle};
use smithay::utils::{SERIAL_COUNTER, Serial, Transform};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::compositor::{BufferAssignment, CompositorClientState, CompositorHandler, CompositorState, SurfaceAttributes, with_states};
use smithay::wayland::dmabuf::{DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier};
use smithay::wayland::cursor_shape::CursorShapeManagerState;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler};
use smithay::wayland::shell::xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{delegate_compositor, delegate_data_device, delegate_dmabuf, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell};

#[derive(Default)]
struct Browser(CompositorClientState);

impl ClientData for Browser {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {}
}

pub struct State {
    compositor: CompositorState,
    shell: XdgShellState,
    shm: ShmState,
    dmabuf: DmabufState,
    seats: SeatState<Self>,
    data: DataDeviceState,
    keyboard: Option<KeyboardHandle<Self>>,
    pointer: Option<PointerHandle<Self>>,
    pub window: Option<ToplevelSurface>,
    windows: Vec<ToplevelSurface>,
    tab: Option<u32>,
    pub kept: std::collections::HashMap<WlSurface, WlBuffer>,
    pub pictures: VecDeque<WlBuffer>,
    pub callbacks: Vec<WlCallback>,
    pub cursor: Option<CursorIcon>,
    size: (i32, i32),
    output: Output,
}

pub struct Private {
    display: Display<State>,
    pub state: State,
}

impl Private {
    pub fn new(device: u64, formats: Vec<Format>) -> Result<Self, Box<dyn std::error::Error>> {
        let display: Display<State> = Display::new()?;
        let handle: DisplayHandle = display.handle();
        let mut seats = SeatState::new();
        let mut seat: Seat<State> = seats.new_wl_seat(&handle, "3dy");
        let (keyboard, pointer) = (seat.add_keyboard(Default::default(), 400, 30)?, seat.add_pointer());
        let mut dmabuf = DmabufState::new();
        let feedback = DmabufFeedbackBuilder::new(device, formats).build()?;
        dmabuf.create_global_with_default_feedback::<State>(&handle, &feedback);
        let output = Output::new("3dy".into(), PhysicalProperties { size: (600, 340).into(), subpixel: Subpixel::Unknown, make: "3dy".into(), model: "tab".into() });
        output.create_global::<State>(&handle);
        CursorShapeManagerState::new::<State>(&handle);
        let state = State {
            compositor: CompositorState::new::<State>(&handle),
            shell: XdgShellState::new::<State>(&handle),
            shm: ShmState::new::<State>(&handle, []),
            data: DataDeviceState::new::<State>(&handle),
            dmabuf,
            seats,
            keyboard: Some(keyboard),
            pointer: Some(pointer),
            window: None,
            windows: Vec::new(),
            tab: None,
            kept: Default::default(),
            pictures: VecDeque::new(),
            callbacks: Vec::new(),
            cursor: Some(CursorIcon::Default),
            size: (1280, 800),
            output,
        };
        Ok(Self { display, state })
    }

    pub fn wakes(&mut self) -> std::io::Result<OwnedFd> {
        self.display.backend().poll_fd().as_fd().try_clone_to_owned()
    }

    pub fn connect(&mut self) -> std::io::Result<UnixStream> {
        let (ours, theirs) = UnixStream::pair()?;
        self.display.handle().insert_client(ours, Arc::new(Browser::default()))?;
        self.state.window = None;
        self.state.windows.clear();
        self.state.kept.clear();
        Ok(theirs)
    }

    pub fn show(&mut self, tab: Option<u32>) {
        self.state.tab = tab;
        self.state.choose();
    }

    pub fn turn(&mut self) {
        let _ = self.display.dispatch_clients(&mut self.state);
        let _ = self.display.flush_clients();
    }

    pub fn resize(&mut self, pixels: (i32, i32), scale: i32) {
        let size = (pixels.0 / scale, pixels.1 / scale);
        if size == self.state.size {
            return;
        }
        self.state.size = size;
        let mode = Mode { size: pixels.into(), refresh: 60_000 };
        self.state.output.change_current_state(Some(mode), Some(Transform::Normal), Some(Scale::Integer(scale)), Some((0, 0).into()));
        self.state.output.set_preferred(mode);
        self.state.configure();
    }

    pub fn shown(&mut self, time: u32) {
        self.state.callbacks.drain(..).for_each(|callback| callback.done(time));
        let _ = self.display.flush_clients();
    }

    pub fn point(&mut self, at: (f64, f64), time: u32) {
        let (Some(pointer), Some(window)) = (self.state.pointer.clone(), self.state.window.clone()) else { return };
        let focus = Some((window.wl_surface().clone(), (0.0, 0.0).into()));
        pointer.motion(&mut self.state, focus, &MotionEvent { location: at.into(), serial: SERIAL_COUNTER.next_serial(), time });
        pointer.frame(&mut self.state);
    }

    pub fn press(&mut self, button: u32, is_down: bool, time: u32) {
        let Some(pointer) = self.state.pointer.clone() else { return };
        let state = if is_down { smithay::backend::input::ButtonState::Pressed } else { smithay::backend::input::ButtonState::Released };
        pointer.button(&mut self.state, &ButtonEvent { serial: SERIAL_COUNTER.next_serial(), time, button, state });
        pointer.frame(&mut self.state);
    }

    pub fn wheel(&mut self, amount: f64, time: u32) {
        let Some(pointer) = self.state.pointer.clone() else { return };
        let frame = AxisFrame::new(time).source(smithay::backend::input::AxisSource::Continuous).value(smithay::backend::input::Axis::Vertical, amount);
        pointer.axis(&mut self.state, frame);
        pointer.frame(&mut self.state);
    }

    pub fn key(&mut self, code: u32, is_down: bool, time: u32) {
        let Some(keyboard) = self.state.keyboard.clone() else { return };
        let state = if is_down { smithay::backend::input::KeyState::Pressed } else { smithay::backend::input::KeyState::Released };
        keyboard.input::<(), _>(&mut self.state, Keycode::new(code + 8), state, SERIAL_COUNTER.next_serial(), time, |_, _, _| FilterResult::Forward);
    }
}

impl State {
    fn configure(&mut self) {
        for window in &self.windows {
        window.with_pending_state(|state| {
            state.size = Some(self.size.into());
            state.states.set(Toplevel::Activated);
            state.states.set(Toplevel::Fullscreen);
        });
        window.send_configure();
        }
    }

    fn choose(&mut self) {
        let wanted = self.tab.map(|tab| format!("tab {tab}"));
        let title = |window: &&ToplevelSurface| with_states(window.wl_surface(), |states| states.data_map.get::<XdgToplevelSurfaceData>().and_then(|data| data.lock().ok()?.title.clone()));
        let window = self.windows.iter().rev().find(|window| wanted.is_some() && title(window) == wanted).cloned();
        if window == self.window {
            return;
        }
        self.window = window.clone();
        self.pictures.drain(..).for_each(|old| old.release());
        if let Some(kept) = window.as_ref().and_then(|window| self.kept.remove(window.wl_surface())) {
            self.pictures.push_back(kept);
        }
        if let Some(keyboard) = self.keyboard.clone() {
            keyboard.set_focus(self, window.map(|window| window.wl_surface().clone()), SERIAL_COUNTER.next_serial());
        }
    }
}

impl CompositorHandler for State {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.compositor
    }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<Browser>().expect("our client").0
    }
    fn commit(&mut self, surface: &WlSurface) {
        let is_window = self.window.as_ref().is_some_and(|window| window.wl_surface() == surface);
        with_states(surface, |states| {
            let mut cached = states.cached_state.get::<SurfaceAttributes>();
            let now = cached.current();
            self.callbacks.append(&mut now.frame_callbacks);
            match now.buffer.take() {
                Some(BufferAssignment::NewBuffer(buffer)) if is_window => {
                    self.pictures.push_back(buffer);
                }
                Some(BufferAssignment::NewBuffer(buffer)) if self.windows.iter().any(|window| window.wl_surface() == surface) => {
                    if let Some(old) = self.kept.insert(surface.clone(), buffer) {
                        old.release();
                    }
                }
                Some(BufferAssignment::NewBuffer(buffer)) => buffer.release(),
                _ => {}
            }
        });
    }
}

impl XdgShellHandler for State {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.shell
    }
    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        self.output.enter(surface.wl_surface());
        self.windows.push(surface);
        self.configure();
        self.choose();
    }
    fn toplevel_destroyed(&mut self, surface: ToplevelSurface) {
        self.windows.retain(|window| *window != surface);
        self.kept.remove(surface.wl_surface());
        self.choose();
    }
    fn title_changed(&mut self, _: ToplevelSurface) {
        self.choose();
    }
    fn new_popup(&mut self, popup: PopupSurface, _: PositionerState) {
        let _ = popup.send_configure();
    }
    fn grab(&mut self, _: PopupSurface, _: WlSeat, _: Serial) {}
    fn reposition_request(&mut self, _: PopupSurface, _: PositionerState, _: u32) {}
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.dmabuf
    }
    fn dmabuf_imported(&mut self, _: &DmabufGlobal, dmabuf: Dmabuf, notifier: ImportNotifier) {
        if dmabuf.num_planes() == 1 { drop(notifier.successful::<State>()) } else { notifier.failed() }
    }
}

impl SeatHandler for State {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seats
    }
    fn focus_changed(&mut self, _: &Seat<Self>, _: Option<&WlSurface>) {}
    fn cursor_image(&mut self, _: &Seat<Self>, image: CursorImageStatus) {
        self.cursor = match image {
            CursorImageStatus::Named(icon) => Some(icon),
            CursorImageStatus::Hidden => None,
            CursorImageStatus::Surface(_) => Some(CursorIcon::Default),
        };
    }
}

impl BufferHandler for State {
    fn buffer_destroyed(&mut self, _: &WlBuffer) {}
}
impl ShmHandler for State {
    fn shm_state(&self) -> &ShmState {
        &self.shm
    }
}
impl SelectionHandler for State {
    type SelectionUserData = ();
}
impl DataDeviceHandler for State {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data
    }
}
impl ClientDndGrabHandler for State {}
impl ServerDndGrabHandler for State {}
impl OutputHandler for State {}
impl smithay::wayland::tablet_manager::TabletSeatHandler for State {}
smithay::delegate_cursor_shape!(State);

delegate_compositor!(State);
delegate_xdg_shell!(State);
delegate_shm!(State);
delegate_dmabuf!(State);
delegate_seat!(State);
delegate_data_device!(State);
delegate_output!(State);
