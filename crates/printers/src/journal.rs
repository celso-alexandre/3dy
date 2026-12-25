use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};

use serde::{Deserialize, Serialize};

use crate::model::JobState;

const LONGEST: u64 = 64 << 10;
const MOST_KEPT: usize = 20;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attempt {
    pub job: String,
    pub name: String,
    pub device: String,
    pub is: JobState,
}

pub struct Journal {
    file: File,
    attempts: Vec<Attempt>,
    is_cut: bool,
}

impl Journal {
    pub fn read(mut file: File) -> io::Result<Self> {
        let mut text = String::new();
        file.seek(SeekFrom::Start(0))?;
        Read::by_ref(&mut file).take(LONGEST).read_to_string(&mut text)?;
        let mut attempts: Vec<Attempt> = Vec::new();
        let whole = text.rfind('\n').map_or(0, |end| end + 1);
        let is_cut = whole < text.len();
        for line in text[..whole].lines() {
            let attempt: Attempt = serde_json::from_str(line).map_err(|_| io::Error::from(io::ErrorKind::InvalidData))?;
            attempts.retain(|known| known.job != attempt.job);
            attempts.push(attempt);
        }
        for attempt in attempts.iter_mut().filter(|attempt| attempt.is == JobState::Sending) {
            attempt.is = JobState::Unclear;
        }
        Ok(Self { file, attempts, is_cut })
    }

    pub fn last(&self) -> Option<&Attempt> {
        self.attempts.last()
    }

    pub fn open(&self) -> Option<&Attempt> {
        self.attempts.iter().rev().find(|attempt| attempt.is.is_open())
    }

    pub fn find(&self, job: &str) -> Option<&Attempt> {
        self.attempts.iter().find(|attempt| attempt.job == job)
    }

    pub fn save(&mut self, attempt: Attempt) -> io::Result<()> {
        self.attempts.retain(|known| known.job != attempt.job);
        self.attempts.push(attempt);
        let extra = self.attempts.len().saturating_sub(MOST_KEPT);
        let mut position = 0;
        self.attempts.retain(|attempt| {
            position += 1;
            position > extra || attempt.is.is_open()
        });
        let mut text = String::new();
        for attempt in &self.attempts {
            text.push_str(&serde_json::to_string(attempt)?);
            text.push('\n');
        }
        if self.is_cut || self.attempts.len() == 1 || extra > 0 || self.file.metadata()?.len() > LONGEST / 2 {
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(text.as_bytes())?;
            self.file.set_len(text.len() as u64)?;
            self.is_cut = false;
        } else {
            self.file.seek(SeekFrom::End(0))?;
            let last = self.attempts.last().ok_or(io::ErrorKind::InvalidData)?;
            self.file.write_all(format!("{}\n", serde_json::to_string(last)?).as_bytes())?;
        }
        self.file.sync_data()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn attempt(job: &str, is: JobState) -> Attempt {
        Attempt { job: job.to_owned(), name: format!("{job}.gcode"), device: "d".to_owned(), is }
    }

    fn file(name: &str) -> File {
        let path = std::env::temp_dir().join(format!("3dy-journal-{name}-{}", std::process::id()));
        let file = File::options().read(true).write(true).create(true).truncate(true).open(&path).expect("made");
        std::fs::remove_file(path).expect("removed");
        file
    }

    #[test]
    fn an_unfinished_start_is_unclear_after_a_restart() {
        let file = file("restart");
        let mut journal = Journal::read(file.try_clone().expect("a copy")).expect("empty");
        journal.save(attempt("a", JobState::Sending)).expect("saved");
        journal.save(attempt("a", JobState::Running)).expect("saved");
        journal.save(attempt("b", JobState::Sending)).expect("saved");
        let again = Journal::read(file).expect("read");
        assert_eq!(again.find("a").map(|attempt| &attempt.is), Some(&JobState::Running));
        assert_eq!(again.open().map(|attempt| (attempt.job.as_str(), &attempt.is)), Some(("b", &JobState::Unclear)));
    }

    #[test]
    fn it_stays_small_and_never_forgets_an_open_start() {
        let file = file("small");
        let mut journal = Journal::read(file.try_clone().expect("a copy")).expect("empty");
        journal.save(attempt("open", JobState::Unclear)).expect("saved");
        for number in 0..300 {
            journal.save(attempt(&format!("n{number}"), JobState::Finished)).expect("saved");
        }
        assert!(file.metadata().expect("size").len() < 8 << 10);
        let again = Journal::read(file).expect("read");
        assert!(again.open().is_some() && again.find("n299").is_some() && again.find("n1").is_none());
    }

    #[test]
    fn a_line_cut_by_a_power_loss_is_dropped_and_other_damage_is_an_error() {
        let mut file = file("damaged");
        let whole = serde_json::to_string(&attempt("a", JobState::Unclear)).expect("text");
        file.write_all(format!("{whole}\n{{\"job\":\"b\"").as_bytes()).expect("written");
        let mut journal = Journal::read(file.try_clone().expect("a copy")).expect("read");
        assert_eq!(journal.open().map(|attempt| attempt.job.as_str()), Some("a"));
        journal.save(attempt("c", JobState::Running)).expect("saved");
        assert!(Journal::read(file.try_clone().expect("a copy")).expect("read").find("c").is_some());
        file.seek(SeekFrom::Start(0)).expect("back");
        file.write_all(b"xx").expect("written");
        assert!(Journal::read(file).is_err());
    }
}
