mod build;
mod cut;
mod flat;
mod glb;
mod join;
mod likeness;
mod nearest;
mod obj;
mod palette;
mod photo;
mod picture;
mod polygon;
mod raw;
mod repair;
mod remake;
mod replace;
mod scene;
mod side;
mod solid;
mod stl;
mod texture;
mod units;
mod vector;

use std::fmt;
use std::path::{Component, Path};

pub use build::{Imported, Options, Report, empty, made, normal, open, sketch};
pub use cut::{Cut, CutProblem, CutReport, Cutting, Lay, Pins, Plane, above, cut};
pub use flat::{as_it_came, best_side, lay_flat, lay_on};
pub use photo::Photo;
pub use join::{Carried, Into, JoinProblem, Joined, join};
pub use repair::Repairs;
pub use remake::{GonePiece, ProjectProblem, ProjectReplaced, ProjectReport, SwappedPiece, replace_project};
pub use replace::{Layer, Lost, PaintFrom, ReplaceProblem, ReplaceReport, Replaced, Replacing, SizeFrom, SizeRule, open_with_picture, replace_part, replace_piece};
pub use side::Side;
pub use solid::Filled;
pub use texture::{KnownPicture, PictureProblem, PictureReplaced, PictureReport, PictureSource, kept_picture, picture_source, replace_picture};
pub use units::Units;

pub type Reader<'a> = &'a dyn Fn(&str) -> Option<Vec<u8>>;

#[cfg(test)]
mod hostile;
#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Stl,
    Obj,
    Glb,
}

impl Kind {
    pub fn of(path: &Path) -> Option<Self> {
        let ending = path.extension()?.to_str()?;
        [("stl", Self::Stl), ("obj", Self::Obj), ("glb", Self::Glb)].into_iter().find(|(known, _)| ending.eq_ignore_ascii_case(known)).map(|(_, kind)| kind)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    Unreadable,
    NotThisKind,
    Empty,
    TooLarge,
    Refused(String),
}

impl fmt::Display for ImportError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreadable => formatter.write_str("the file cannot be read"),
            Self::NotThisKind => formatter.write_str("the file does not contain what its name says"),
            Self::Empty => formatter.write_str("the file has no surface"),
            Self::TooLarge => formatter.write_str("the file has too many triangles"),
            Self::Refused(reason) => write!(formatter, "the project could not be built: {reason}"),
        }
    }
}

impl std::error::Error for ImportError {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Note {
    InvalidTriangles { count: usize },
    Truncated { missing: usize },
    MissingFile { name: String },
    UnreadablePicture { name: String },
}

const LARGEST_COMPANION: u64 = 512 << 20;

pub fn beside(path: &Path) -> impl Fn(&str) -> Option<Vec<u8>> {
    let folder = path.parent().filter(|folder| !folder.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    let real = slicer_guard::real_path(&folder).ok();
    move |name| {
        let real = real.as_ref()?;
        let name = name.trim_matches('"').replace('\\', "/");
        let relative = Path::new(&name);
        let is_plain = relative.components().all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
        let inside = is_plain.then(|| folder.join(relative));
        let next_to = relative.file_name().map(|name| folder.join(name));
        [inside, next_to].into_iter().flatten().find_map(|path| {
            let path = slicer_guard::real_path(&path).ok().filter(|path| path.starts_with(real))?;
            let details = slicer_guard::details(&path).ok()?;
            (details.is_file && details.size <= LARGEST_COMPANION).then(|| slicer_package::door::read(&path).ok())?
        })
    }
}
