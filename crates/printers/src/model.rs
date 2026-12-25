use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::secret::Secret;

pub const MOST_FILES: usize = 1000;
const LONGEST_NAME: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Model {
    KobraX,
    KobraXAce,
    A1Mini,
}

impl Model {
    pub fn of_machine(machine: &str) -> Option<Self> {
        match machine {
            "kobra_x" => Some(Self::KobraX),
            "kobra_x7" => Some(Self::KobraXAce),
            "a1_mini" => Some(Self::A1Mini),
            _ => None,
        }
    }

    pub fn needs_code(self) -> bool {
        self == Self::A1Mini
    }

    pub fn ports(self) -> Ports {
        match self {
            Self::KobraX | Self::KobraXAce => Ports { talk: 9883, files: 18910, first_data: 0, last_data: 0 },
            Self::A1Mini => Ports { talk: 8883, files: if cfg!(feature = "rehearsal") { 10990 } else { 990 }, first_data: 50000, last_data: 50100 },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ports {
    pub talk: u16,
    pub files: u16,
    pub first_data: u16,
    pub last_data: u16,
}

impl Ports {
    pub fn all(self) -> Vec<u16> {
        let data = self.first_data..=self.last_data;
        [self.talk, self.files].into_iter().chain(data).filter(|port| *port != 0).collect()
    }

    pub fn allows(self, port: u16) -> bool {
        port != 0 && (port == self.talk || port == self.files || (self.first_data..=self.last_data).contains(&port))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub device: String,
    pub certificate: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub printer: String,
    pub model: Model,
    pub address: Ipv4Addr,
    pub code: Option<Secret>,
    pub known: Option<Identity>,
    pub are_several_colors_proven: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roll {
    pub place: u8,
    pub is_ready: bool,
    pub color: Option<[u8; 3]>,
    pub material: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    #[default]
    Unknown,
    Idle,
    Preparing,
    Printing,
    Paused,
    Finished,
    Failed,
    Busy,
}

impl Phase {
    pub fn is_quiet(self) -> bool {
        matches!(self, Self::Idle | Self::Finished | Self::Failed)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub phase: Phase,
    pub file: Option<String>,
    pub percent: Option<u8>,
    pub layer: Option<u32>,
    pub layers: Option<u32>,
    pub minutes_left: Option<u32>,
    pub code: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Contact {
    Connecting,
    Here,
    Lost(Reason),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seen {
    pub contact: Contact,
    pub official_program: Option<Reason>,
    pub state: State,
    pub rolls: Vec<Roll>,
    pub job: Option<Followed>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Followed {
    pub job: String,
    pub name: String,
    pub is: JobState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum JobState {
    Sending,
    Running,
    Refused(i64),
    Unclear,
    Finished,
    Failed,
    Stopped,
    Ended,
    NotStarted,
}

impl JobState {
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Sending | Self::Unclear)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Stored {
    pub folder: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredFile {
    pub file: Stored,
    pub bytes: Option<u64>,
    pub changed: Option<u64>,
    pub is_ours: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileList {
    pub files: Vec<StoredFile>,
    pub is_complete: bool,
    pub free: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Deleted {
    pub gone: Vec<Stored>,
    pub kept: Vec<Stored>,
    pub unknown: Vec<Stored>,
    pub ended: Option<Reason>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pair {
    pub tool: u8,
    pub color: [u8; 3],
    pub material: String,
    pub place: u8,
    pub roll_color: Option<[u8; 3]>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Wanted {
    pub tool: u8,
    pub color: [u8; 3],
    pub material: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    Gcode,
    Package,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Load {
    pub job: String,
    pub name: String,
    pub kind: Kind,
    pub bytes: u64,
    pub sha256: String,
    pub gcode_md5: String,
    pub plate: String,
    pub tools: Vec<Wanted>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonsClick {
    pub plate_is_clear: bool,
    pub rolls_are_right: bool,
}

impl PersonsClick {
    pub fn is_whole(&self) -> bool {
        self.plate_is_clear && self.rolls_are_right
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    Pause,
    Resume,
    Stop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Order {
    Refresh,
    Upload(Load),
    CancelUpload,
    Start { job: String, pairs: Vec<Pair>, by: PersonsClick },
    Control { job: String, control: Control },
    DidNotStart { job: String },
    ListFiles,
    Picture(Stored),
    Delete { files: Vec<Stored> },
    StopDeleting,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Seen(Seen),
    Identity(Identity),
    Upload { job: String, sent: u64, of: u64 },
    Uploaded { job: String },
    UploadFailed { job: String, why: Reason },
    Refused { order: String, why: Reason },
    Files { files: Vec<StoredFile>, is_first: bool, is_last: bool, is_complete: bool, free: Option<u64> },
    Picture { file: Stored, why_not: Option<Reason> },
    Deleting { done: usize, of: usize },
    Deleted { gone: Vec<Stored>, kept: Vec<Stored>, unknown: Vec<Stored>, is_last: bool, ended: Option<Reason> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reason {
    NoAnswer,
    ConnectionLost,
    CloudMode,
    DeveloperModeOff,
    DeveloperModeUnknown,
    WrongModel,
    OtherPrinter,
    CertificateChanged,
    WrongCode,
    NeedsVendorCertificate,
    SecureConnection,
    TooManyConnections,
    StrangeAnswer(String),
    AceUnproven,
    SeveralColorsUnproven,
    TooManyColors,
    RollUnitUnproven,
    Printing,
    StateUnknown,
    OtherJobRunning,
    EarlierStartUnclear,
    AlreadyStarted,
    NotUploaded,
    UploadRunning,
    NotConfirmed,
    WrongMapping,
    RollNotReady(u8),
    RollWrongMaterial(u8),
    RollChanged(u8),
    PrinterProblem(i64),
    NoCard,
    WrongPlate,
    StorageFull,
    UploadRefused(i64),
    UploadCut,
    FileChanged,
    NotOurJob,
    NothingToPause,
    NothingToResume,
    AlreadyIdle,
    NotListed,
    FileRefused(i64),
    Unclear,
    Cancelled,
    DeletingRunning,
    CannotRemember,
    InUse,
    NotOffered,
}

impl Reason {
    pub fn key(&self) -> &'static str {
        match self {
            Self::NoAnswer => "no_answer",
            Self::ConnectionLost => "connection_lost",
            Self::CloudMode => "cloud_mode",
            Self::DeveloperModeOff => "developer_mode_off",
            Self::DeveloperModeUnknown => "developer_mode_unknown",
            Self::WrongModel => "wrong_model",
            Self::OtherPrinter => "other_printer",
            Self::CertificateChanged => "certificate_changed",
            Self::WrongCode => "wrong_code",
            Self::NeedsVendorCertificate => "needs_vendor_certificate",
            Self::SecureConnection => "secure_connection",
            Self::TooManyConnections => "too_many_connections",
            Self::StrangeAnswer(_) => "strange_answer",
            Self::AceUnproven => "ace_unproven",
            Self::SeveralColorsUnproven => "several_colors_unproven",
            Self::TooManyColors => "too_many_colors",
            Self::RollUnitUnproven => "roll_unit_unproven",
            Self::Printing => "printing",
            Self::StateUnknown => "state_unknown",
            Self::OtherJobRunning => "other_job_running",
            Self::EarlierStartUnclear => "earlier_start_unclear",
            Self::AlreadyStarted => "already_started",
            Self::NotUploaded => "not_uploaded",
            Self::UploadRunning => "upload_running",
            Self::NotConfirmed => "not_confirmed",
            Self::WrongMapping => "wrong_mapping",
            Self::RollNotReady(_) => "roll_not_ready",
            Self::RollWrongMaterial(_) => "roll_wrong_material",
            Self::RollChanged(_) => "roll_changed",
            Self::PrinterProblem(_) => "printer_problem",
            Self::NoCard => "no_card",
            Self::WrongPlate => "wrong_plate",
            Self::StorageFull => "storage_full",
            Self::UploadRefused(_) => "upload_refused",
            Self::UploadCut => "upload_cut",
            Self::FileChanged => "file_changed",
            Self::NotOurJob => "not_our_job",
            Self::NothingToPause => "nothing_to_pause",
            Self::NothingToResume => "nothing_to_resume",
            Self::AlreadyIdle => "already_idle",
            Self::NotListed => "not_listed",
            Self::FileRefused(_) => "file_refused",
            Self::Unclear => "unclear",
            Self::Cancelled => "cancelled",
            Self::DeletingRunning => "deleting_running",
            Self::CannotRemember => "cannot_remember",
            Self::InUse => "in_use",
            Self::NotOffered => "not_offered",
        }
    }

    pub fn is_for_official_program(&self) -> bool {
        matches!(
            self,
            Self::CloudMode
                | Self::DeveloperModeOff
                | Self::DeveloperModeUnknown
                | Self::NeedsVendorCertificate
                | Self::SecureConnection
                | Self::AceUnproven
                | Self::SeveralColorsUnproven
                | Self::TooManyColors
                | Self::RollUnitUnproven
        )
    }

    pub fn words(&self) -> String {
        let number = match self {
            Self::RollNotReady(place) | Self::RollWrongMaterial(place) | Self::RollChanged(place) => i64::from(*place) + 1,
            Self::PrinterProblem(code) | Self::UploadRefused(code) | Self::FileRefused(code) => *code,
            _ => 0,
        };
        crate::text::fill(&format!("reason.{}", self.key()), &[("number", &number.to_string())])
    }
}

pub(crate) fn shown(name: &str) -> Option<String> {
    let is_plain = !name.is_empty() && name.chars().count() <= LONGEST_NAME && name.len() <= 4 * LONGEST_NAME;
    let is_hidden = |letter: char| letter.is_control() || matches!(letter, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}');
    (is_plain && !name.chars().any(is_hidden)).then(|| name.to_owned())
}
