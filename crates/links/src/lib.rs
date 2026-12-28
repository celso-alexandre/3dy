mod credit;
mod download;
mod handler;
mod link;
mod models;
mod place;
pub mod text;
#[cfg(windows)]
mod windows_handler;

pub use credit::{Credit, Original, Selling};
pub use download::{Client, Failure, HOSTS, Limits, Progress};
#[cfg(not(windows))]
pub use handler::Handler;
pub use handler::{DESKTOP_FILE, HandlerProblem, SCHEMES, Status};
#[cfg(windows)]
pub use windows_handler::Handler;
pub use link::{Argument, Link, Refusal, argument, is_link};
pub use models::{ModelFile, TRELLIS, model_limits};
pub use place::{Partial, downloads_folder};
