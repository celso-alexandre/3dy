use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

const KINDS: &str = "*.3mf *.stl *.obj *.png *.jpg *.jpeg *.3MF *.STL *.OBJ *.PNG *.JPG *.JPEG";
const PICTURES: &str = "*.png *.jpg *.jpeg *.PNG *.JPG *.JPEG";
const KINDS_TO_JOIN: &str = "*.3mf *.stl *.obj *.glb *.png *.jpg *.jpeg *.3MF *.STL *.OBJ *.GLB *.PNG *.JPG *.JPEG";

pub use slicer_guard::Chosen as Answer;

static IS_ASKING: AtomicBool = AtomicBool::new(false);

fn one_at_a_time(ask: impl FnOnce() -> Answer) -> Answer {
    if IS_ASKING.swap(true, Ordering::AcqRel) {
        return Answer::Cancelled;
    }
    let answer = ask();
    IS_ASKING.store(false, Ordering::Release);
    answer
}

pub fn choose_open(folder: &Path) -> Answer {
    one_at_a_time(|| slicer_guard::choose_open(folder, KINDS))
}

pub fn choose_picture(folder: &Path) -> Answer {
    one_at_a_time(|| slicer_guard::choose_open(folder, PICTURES))
}

pub fn choose_to_join(folder: &Path) -> Answer {
    one_at_a_time(|| slicer_guard::choose_open(folder, KINDS_TO_JOIN))
}

pub fn choose_save(suggested: &Path) -> Answer {
    one_at_a_time(|| slicer_guard::choose_save(suggested, "*.3mf"))
}

pub fn typed_path(text: &str) -> PathBuf {
    let text = text.trim().trim_matches(['"', '\'']);
    let text = text.strip_prefix("file://").unwrap_or(text);
    match (text.strip_prefix("~/"), std::env::var_os("HOME")) {
        (Some(rest), Some(home)) => PathBuf::from(home).join(rest),
        _ => text.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_second_question_waits_for_no_one() {
        let second = std::cell::Cell::new(None);
        let first = one_at_a_time(|| {
            second.set(Some(one_at_a_time(|| Answer::Unavailable)));
            Answer::Unavailable
        });
        assert_eq!((first, second.into_inner()), (Answer::Unavailable, Some(Answer::Cancelled)));
        assert_eq!(one_at_a_time(|| Answer::Unavailable), Answer::Unavailable);
    }

    #[test]
    fn typed_paths_may_be_pasted_from_anywhere() {
        assert_eq!(typed_path(" \"/a/b c.3mf\" "), PathBuf::from("/a/b c.3mf"));
        assert_eq!(typed_path("file:///a.3mf"), PathBuf::from("/a.3mf"));
        assert!(typed_path("~/a.3mf").is_absolute());
    }
}
