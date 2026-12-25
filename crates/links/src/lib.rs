mod credit;
mod download;
mod handler;
mod link;
mod place;
pub mod text;

pub use credit::{Credit, Original, Selling};
pub use download::{Client, Failure, HOSTS, Limits, Progress};
pub use handler::{DESKTOP_FILE, Handler, HandlerProblem, SCHEMES, Status};
pub use link::{Argument, Link, Refusal, argument, is_link};
pub use place::{Partial, downloads_folder};
