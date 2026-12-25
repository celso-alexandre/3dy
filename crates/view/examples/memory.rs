use slicer_mcp::{Control, PictureRequest, Pictures, Subject, default_machines, open_project};
use slicer_view::picture::Painter;

fn report(stage: &str) {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let read = |key: &str| status.lines().find_map(|line| line.strip_prefix(key)).and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) / 1024;
    println!("{stage:<22} heap {:>4} MB, resident {:>4} MB, peak {:>4} MB", read("RssAnon:"), read("VmRSS:"), read("VmHWM:"));
    let _ = std::fs::write("/proc/self/clear_refs", "5");
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::args().nth(1).ok_or("a file")?;
    report("start");
    let opened = open_project(std::path::Path::new(&path)).map_err(|error| format!("{error:?}"))?;
    report("opened");
    let document = opened.editor.document().clone();
    let painter = Painter::new(default_machines());
    let shapes = painter.shapes(&document);
    report("geometry");
    for (round, size) in [[672, 504], [672, 504], [1008, 1008], [1008, 1008]].into_iter().enumerate() {
        let angles = if size[0] > 1000 { vec!["front".to_owned(), "back".to_owned(), "left".to_owned(), "right".to_owned()] } else { Vec::new() };
        let request = PictureRequest { document: document.clone(), subject: Subject::AllPlates, angles, zoom: None, marks: vec!["spots".to_owned()], layer: None, color_by: None, parts: None, grid: true, size };
        painter.draw(&request, &Control::default()).map_err(|refusal| format!("{refusal:?}"))?;
        report(&format!("picture {round}"));
    }
    let mut document = document;
    document.plates[0].label = "M".to_owned();
    let output = std::path::Path::new(&path).with_file_name("memory-out.3mf");
    let project = |compatibility: &_| slicer_project::write(&document, compatibility, &opened.carried);
    slicer_threemf::save(&document, opened.source.as_ref(), &project, &output)?;
    report("saved");
    drop(shapes);
    std::fs::remove_file(output)?;
    Ok(())
}
