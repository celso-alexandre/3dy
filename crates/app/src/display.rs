use eframe::egui;
use eframe::egui_wgpu::wgpu::rwh::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
pub use wayland_client::Connection;
use wayland_client::backend::Backend;

#[allow(unsafe_code)]
pub fn window_connection(window: &impl HasDisplayHandle) -> Option<Connection> {
    let RawDisplayHandle::Wayland(handle) = window.display_handle().ok()?.as_raw() else { return None };
    let backend = unsafe { Backend::from_foreign_display(handle.display.as_ptr().cast()) };
    Some(Connection::from_backend(backend))
}

pub fn reachable() -> std::io::Result<()> {
    let set = |name: &str| std::env::var(name).ok().filter(|value| !value.is_empty());
    let wayland = set("WAYLAND_DISPLAY").map(|name| std::path::PathBuf::from(set("XDG_RUNTIME_DIR").unwrap_or_default()).join(name));
    let old = set("DISPLAY").and_then(|name| name.strip_prefix(':').map(|rest| rest.split('.').next().unwrap_or(rest).to_owned()));
    let old = old.map(|number| std::path::PathBuf::from(format!("/tmp/.X11-unix/X{number}")));
    let mut result = Err(std::io::Error::new(std::io::ErrorKind::NotFound, "no screen"));
    for screen in [wayland, old].into_iter().flatten() {
        result = std::os::unix::net::UnixStream::connect(screen).map(drop);
        if result.is_ok() {
            break;
        }
    }
    result
}

pub struct Pointer {
    connection: x11rb::rust_connection::RustConnection,
    window: u32,
}

impl Pointer {
    pub fn of(window: &impl HasWindowHandle) -> Option<Self> {
        let window = match window.window_handle().ok()?.as_raw() {
            RawWindowHandle::Xlib(handle) => u32::try_from(handle.window).ok()?,
            RawWindowHandle::Xcb(handle) => handle.window.get(),
            _ => return None,
        };
        let (connection, _) = x11rb::connect(None).ok()?;
        Some(Self { connection, window })
    }

    pub fn place(&self, scale: f32) -> Option<egui::Pos2> {
        use x11rb::protocol::xproto::ConnectionExt;
        let found = self.connection.query_pointer(self.window).ok()?.reply().ok()?;
        Some(egui::pos2(f32::from(found.win_x), f32::from(found.win_y)) / scale)
    }
}
