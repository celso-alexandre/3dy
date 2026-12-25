use std::path::Path;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [ours, theirs] = &arguments[..] else { return Err("usage: compare OURS THEIRS".into()) };
    let comparison = slicer_engine::compare(Path::new(ours), Path::new(theirs))?;
    let name = |key: &str| slicer_mcp::Knowledge::standard().get(key).map_or_else(|| key.to_owned(), |known| known.name.to_owned());
    comparison.lines(&name).iter().for_each(|line| println!("{line}"));
    Ok(())
}
