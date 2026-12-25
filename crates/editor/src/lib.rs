mod color;
mod adopt;
mod command;
mod editor;
mod error;
mod history;
mod item;
mod palette;
mod primitive;
mod problem;
mod repair;
mod settings;
mod shape;
mod transaction;
mod units;
mod usage;

pub use command::PlateTarget;
pub use command::{
    Batch, Command, Copied, GestureId, MemberPositions, ObjectTarget, PartTarget, PieceTarget, PurgeChange, Section,
    SlotChange, Target, UnitTarget,
};
pub use editor::{Change, Created, Draft, Editor, Outcome};
pub use error::{Conflict, EditError, ErrorKind};
pub use history::{Limits, Position, StepSummary};
pub use item::{Item, Origin, Revision, StepId};
pub use palette::unused_colors;
pub use problem::{Fix, Problem};
pub use settings::effective;
pub use shape::{shape_change, share_shape};
pub use units::{MemberReport, MissingPlacements, PlatePlacements, UnitReport, unit_report, units_on_plate};

pub const MAXIMUM_COLORS_PER_PLATE: usize = 32;
