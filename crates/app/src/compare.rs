use std::error::Error;
use std::ffi::OsString;
use std::path::Path;

use slicer_engine::Problem;
use slicer_mcp::Knowledge;

pub fn lines(ours: &Path, theirs: &Path) -> Result<Vec<String>, Problem> {
    let name = |key: &str| Knowledge::standard().get(key).map_or_else(|| key.to_owned(), |known| known.name.to_owned());
    Ok(slicer_engine::compare(ours, theirs)?.lines(&name))
}

pub fn run(files: &[OsString]) -> Result<(), Box<dyn Error>> {
    let [ours, theirs] = files else { return Err("usage: 3dy compare OURS THEIRS".into()) };
    lines(Path::new(ours), Path::new(theirs))?.iter().for_each(|line| println!("{line}"));
    Ok(())
}
