use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use crate::feed::Feed;
use crate::model::{Control, FileList, Identity, Load, Pair, Reason, Roll, State, Stored};

#[derive(Clone, Copy, Debug)]
pub struct Patience {
    pub first: Duration,
    pub watch: Duration,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sign {
    Going,
    Paused,
    Finished,
    Failed(i64),
    Stopped,
    Only,
}

#[derive(Debug)]
pub enum News {
    Sign { file: Option<String>, sign: Sign },
    Files(Result<FileList, Reason>),
    Picture { file: Stored, picture: Result<Vec<u8>, Reason> },
    Deleted { file: Stored, result: Result<(), Reason> },
}

#[derive(Clone, Debug)]
pub struct View {
    pub official_program: Option<Reason>,
    pub state: State,
    pub state_at: Option<Instant>,
    pub rolls: Vec<Roll>,
    pub rolls_at: Option<Instant>,
    pub blocked: Option<Reason>,
}

impl View {
    pub fn new() -> Self {
        Self { official_program: None, state: State::default(), state_at: None, rolls: Vec::new(), rolls_at: None, blocked: None }
    }
}

pub enum Moved {
    Sent(u64),
    Done(Result<String, Reason>),
}

pub type Sending = Box<dyn FnOnce(Feed, &Sender<Moved>, &Arc<AtomicBool>) + Send>;

pub trait Driver {
    fn identity(&self) -> Identity;
    fn patience(&self) -> Patience;
    fn poll(&mut self, time: Duration) -> Result<Vec<News>, Reason>;
    fn view(&self) -> &View;
    fn ask_state(&mut self) -> Result<(), Reason>;
    fn ask_rolls(&mut self) -> Result<(), Reason>;
    fn is_free(&self) -> bool;
    fn why_not(&self, load: &Load) -> Option<Reason>;
    fn upload(&mut self, load: &Load) -> Result<Sending, Reason>;
    fn start(&mut self, load: &Load, name: &str, pairs: &[Pair]) -> Result<(), Reason>;
    fn control(&mut self, control: Control) -> Result<(), Reason>;
    fn ask_files(&mut self) -> Result<(), Reason>;
    fn ask_picture(&mut self, file: &Stored) -> Result<(), Reason>;
    fn delete(&mut self, file: &Stored) -> Result<(), Reason>;
    fn close(self: Box<Self>);
}
