use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use slicer_engine::Slice;
use slicer_guard::Handed;
use slicer_package::Package;

pub fn folder() -> std::io::Result<PathBuf> {
    let own = std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from).filter(|path| path.is_absolute());
    let base = own.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".cache")));
    let folder = base.ok_or_else(|| std::io::Error::other("no home folder"))?.join("3dy/to-print");
    std::fs::create_dir_all(&folder)?;
    Ok(folder)
}

fn file_name(label: &str) -> String {
    let safe: String = label.chars().map(|letter| if letter.is_alphanumeric() || " -_".contains(letter) { letter } else { ' ' }).collect();
    let words = safe.split_whitespace().collect::<Vec<_>>().join(" ");
    let short: String = words.chars().take(60).collect();
    format!("{}.gcode.3mf", if short.is_empty() { "1" } else { &short })
}

fn emptied(model: &str) -> Option<String> {
    let resources = model.find("<resources")?;
    let after_resources = resources + model[resources..].find("</resources>")? + "</resources>".len();
    let build = after_resources + model[after_resources..].find("<build")?;
    let end = build + model[build..].find("</build>")? + "</build>".len();
    Some([&model[..resources], "<resources>\n </resources>", &model[after_resources..build], "<build/>", &model[end..]].concat())
}

pub fn keep_only_the_print(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    const MODEL: &str = "3D/3dmodel.model";
    const RELATIONS: &str = "3D/_rels/3dmodel.model.rels";
    let mut package = Package::read(path)?;
    let model = String::from_utf8(package.bytes(MODEL)?)?;
    let model = emptied(&model).ok_or("the model has no build")?;
    let meshes: Vec<String> = package.entries().filter(|entry| entry.starts_with("3D/Objects/") || *entry == RELATIONS).map(str::to_owned).collect();
    meshes.iter().for_each(|entry| package.remove(entry));
    package.set(MODEL, model.into_bytes());
    Ok(package.write(path)?)
}

pub fn hand_over(slice: &Slice, label: &str, program: &str, tell: &mut dyn FnMut(Handed)) {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let exported = || -> Result<std::fs::File, Box<dyn std::error::Error>> {
        let path = folder()?.join(format!("{}-{}.gcode.3mf", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let ready = slice.export_package(&path).map_err(Into::into).and_then(|_| keep_only_the_print(&path)).and_then(|()| Ok(std::fs::File::open(&path)?));
        let _ = std::fs::remove_file(&path);
        ready
    };
    match exported() {
        Ok(file) => slicer_guard::hand_to_program(program, file, &file_name(label), tell),
        Err(error) => tell(Handed::Failed { reason: error.to_string() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_for_the_printer_program_has_no_meshes() {
        let path = std::env::temp_dir().join(format!("3dy-print-{}.gcode.3mf", std::process::id()));
        let mut package = Package::new();
        let model = "<model>\n <metadata name=\"a\">b</metadata>\n <resources><object id=\"1\"/></resources>\n <build p:UUID=\"x\"><item objectid=\"1\"/></build>\n</model>";
        for (entry, text) in [("3D/3dmodel.model", model), ("3D/Objects/a.model", "mesh"), ("3D/_rels/3dmodel.model.rels", "x"), ("Metadata/plate_1.gcode", "G1")] {
            package.set(entry, text.as_bytes().to_vec());
        }
        package.write(&path).expect("written");
        keep_only_the_print(&path).expect("emptied");
        let package = Package::read(&path).expect("read");
        assert_eq!(package.entries().collect::<Vec<_>>(), ["3D/3dmodel.model", "Metadata/plate_1.gcode"]);
        let model = String::from_utf8(package.bytes("3D/3dmodel.model").expect("the model")).expect("text");
        assert!(model.contains("<metadata name=\"a\">b</metadata>") && model.contains("<build/>") && !model.contains("object"));
        std::fs::remove_file(path).expect("removed");
    }

    #[test]
    fn plate_names_become_safe_file_names() {
        assert_eq!(file_name("../a/b: \"c\""), "a b c.gcode.3mf");
        assert_eq!(file_name("///"), "1.gcode.3mf");
        assert!(file_name(&"x".repeat(300)).len() < 80);
    }
}
