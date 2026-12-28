use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use slicer_guard::Alone;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use slicer_guard::AsOwn;
use serde_json::{Value, json};
use slicer_engine::EngineWork;
use slicer_generator::GeneratorWork;
use slicer_guard::Work;
use slicer_links::{Client, Failure, Handler, Link, Partial, Progress, Status, downloads_folder};

use crate::text::fill;

pub const ROLE: &str = "download";
const PRINTER_PROGRAM: &str = "3dy-printer";
const SITE: &str = "https://makerworld.com/";
const LONGEST_ADDRESS: usize = 2048;
const STEP: Duration = Duration::from_millis(120);
const SILENCE: Duration = Duration::from_secs(60);
const MOST_MEMORY: u64 = 1536 << 20;

pub struct OutsideWork;

struct Downloading(Alone);

impl Drop for Downloading {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn handler_state(note: Option<String>) -> Value {
    let status = Handler::standard().map(|handler| handler.status());
    let note = note.or_else(|| match &status {
        Some(Status::Overruled(name)) => Some(slicer_links::text::fill("handler.overruled", &[("name", name)])),
        _ => None,
    });
    json!({"handler": {"on": status.is_some_and(|status| status != Status::Off), "note": note}})
}

fn switch(is_on: bool) -> Value {
    let done = Handler::standard().map(|handler| if is_on { handler.turn_on() } else { handler.turn_off() });
    handler_state(done.and_then(Result::err).map(|problem| problem.message()))
}

#[cfg(windows)]
pub fn forget() -> std::process::ExitCode {
    let is_off = Handler::standard().is_none_or(|handler| handler.turn_off().is_ok());
    let is_forgotten = slicer_guard::forget_containers(&["", slicer_printers::WORKER, ROLE]);
    if is_off && is_forgotten { std::process::ExitCode::SUCCESS } else { std::process::ExitCode::FAILURE }
}

fn printer_program(own: &Path) -> PathBuf {
    own.with_file_name(format!("{PRINTER_PROGRAM}{}", std::env::consts::EXE_SUFFIX))
}

fn is_page(address: &str) -> bool {
    address.len() <= LONGEST_ADDRESS && address.starts_with(SITE) && address.bytes().all(|byte| byte.is_ascii_graphic())
}

fn failed(failure: Failure) -> Value {
    json!({"failure": failure.message()})
}

fn download(address: &str, window: &slicer_guard::Link) -> Result<PathBuf, Value> {
    let link = Link::read(address).map_err(|refusal| json!({"refused": refusal.message()}))?;
    let on_disk = |error: io::Error| failed(Failure::of_disk(&error));
    let folder = downloads_folder().ok_or_else(|| failed(Failure::Disk))?;
    let partial = Partial::create(&folder).map_err(on_disk)?;
    let (child, news) = slicer_guard::start_alone(ROLE).map_err(on_disk)?;
    let _child = Downloading(child);
    news.send(&address, &[partial.file.as_own()]).map_err(on_disk)?;
    let mut heard = Instant::now();
    loop {
        if window.is_ready(Duration::ZERO).unwrap_or(true) {
            return Err(failed(Failure::Cancelled));
        }
        if heard.elapsed() > SILENCE {
            return Err(failed(Failure::TooSlow));
        }
        if !news.is_ready(STEP).unwrap_or(true) {
            continue;
        }
        heard = Instant::now();
        match news.receive::<News>() {
            Ok(Some((News::Step { received, total }, _))) => {
                window.send(&json!({"received": received, "total": total}), &[]).map_err(on_disk)?;
            }
            Ok(Some((News::Failed(failure), _))) => return Err(failed(failure)),
            Ok(Some((News::Done, _))) => return partial.keep(&folder, link.name()).map_err(on_disk),
            _ => return Err(failed(Failure::CutOff)),
        }
    }
}

impl Work for OutsideWork {
    fn support(&self) -> Result<(), String> {
        EngineWork.support()
    }

    fn slice(&self, details: Value, folder: &Path, link: &slicer_guard::Link) {
        EngineWork.slice(details, folder, link);
    }

    fn can_make(&self, details: Value) -> Value {
        let work = GeneratorWork::installed();
        if details == slicer_generator::ADVICE { work.advice() } else { work.can_make() }
    }

    fn make(&self, _: Value, folder: &Path, link: &slicer_guard::Link) {
        GeneratorWork::installed().make(folder, link);
    }

    fn printers(&self, details: Value, window: &slicer_guard::Link) {
        let program = std::env::current_exe().map(|own| printer_program(&own));
        let (Ok(ask), Some(folder), Ok(program)) = (serde_json::from_value(details), slicer_printers::Book::standard_folder(), program) else { return };
        if let Err(error) = slicer_printers::serve(ask, window, &folder, &program) {
            eprintln!("printer: {error}");
        }
    }

    fn links(&self, details: Value, window: &slicer_guard::Link) -> Option<PathBuf> {
        let answer = if let Some(address) = details["accept"].as_str() {
            match download(address, window) {
                Ok(path) => return Some(path),
                Err(answer) => answer,
            }
        } else if let Some(is_on) = details["switch"].as_bool() {
            switch(is_on)
        } else if let Some(address) = details["page"].as_str() {
            json!({"opened": is_page(address) && slicer_guard::open_page(address)})
        } else if details["status"].as_bool() == Some(true) {
            handler_state(None)
        } else {
            return None;
        };
        let _ = window.send(&answer, &[]);
        None
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
enum News {
    Step { received: u64, total: u64 },
    Failed(Failure),
    Done,
}

pub fn serve(link: slicer_guard::Owned) -> Result<(), Box<dyn std::error::Error>> {
    slicer_guard::enter_for_downloads(MOST_MEMORY)?;
    let news = slicer_guard::Link::from_file(link)?;
    let (address, files) = news.receive::<String>()?.ok_or("nothing to download")?;
    let link = Link::read(&address).map_err(|refusal| refusal.message())?;
    let file = File::from(files.into_iter().next().ok_or("no place to write")?);
    let progress = Progress::default();
    let result = std::thread::scope(|scope| {
        let work = scope.spawn(|| Client::default().fetch_into(&link, &file, &progress));
        let mut told = 0;
        while !work.is_finished() {
            let received = progress.received.load(Ordering::Relaxed);
            if received != told {
                told = received;
                let _ = news.send(&News::Step { received, total: progress.total.load(Ordering::Relaxed) }, &[]);
            }
            std::thread::sleep(STEP);
        }
        work.join().unwrap_or(Err(Failure::NotAProject))
    });
    news.send(&result.map_or_else(News::Failed, |()| News::Done), &[])?;
    Ok(())
}

pub fn amount(received: u64, total: Option<u64>) -> String {
    let size = |bytes: u64| slicer_language::decimal(&format!("{:.1}", bytes as f64 / 1e6));
    match total {
        Some(total) => fill("links.amount", &[("received", &size(received)), ("total", &size(total))]),
        None => fill("links.received", &[("received", &size(received))]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_printing_program_is_beside_this_one_with_the_name_the_system_gives() {
        let beside = printer_program(&Path::new("folder").join("3dy"));
        assert_eq!(beside, Path::new("folder").join(if cfg!(windows) { "3dy-printer.exe" } else { "3dy-printer" }));
    }

    #[test]
    fn only_pages_of_the_site_are_opened() {
        assert!(is_page("https://makerworld.com/search/models?keyword=Vase"));
        for address in ["https://makerworld.com.other.site/", "http://makerworld.com/", "file:///etc/passwd", "https://makerworld.com/a b", "--help"] {
            assert!(!is_page(address), "{address}");
        }
    }

    #[test]
    fn unknown_wishes_and_other_links_do_nothing() {
        let (window, other) = slicer_guard::Link::pair().expect("a pair");
        for wish in [json!({}), json!([1]), json!({"accept": 3}), json!({"again": "/bin/sh"})] {
            assert_eq!(OutsideWork.links(wish, &other), None);
            assert!(!window.is_ready(Duration::ZERO).expect("polled"));
        }
        for wish in [json!({"page": "https://other.site/"}), json!({"accept": "bambustudio://open?file=https://other.site/a.3mf"})] {
            assert_eq!(OutsideWork.links(wish, &other), None);
            let (answer, _) = window.receive::<Value>().expect("heard").expect("an answer");
            assert!(answer["refused"].is_string() || answer["opened"] == false, "{answer}");
        }
    }
}
