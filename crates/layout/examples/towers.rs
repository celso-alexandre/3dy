use std::path::Path;

fn main() {
    for path in std::io::stdin().lines().map_while(Result::ok) {
        let read = slicer_package::Package::read(Path::new(&path)).map_err(|error| error.to_string());
        let loaded = match read.and_then(|package| slicer_threemf::load(package).map_err(|error| error.to_string())) {
            Ok(loaded) => loaded,
            Err(error) => {
                println!("unread\t{error}");
                continue;
            }
        };
        let document = match loaded.project {
            Some(project) => slicer_project::reconcile(loaded.document, &project, &loaded.evidence).document,
            None => slicer_project::adopt(loaded.document),
        };
        for plate in &document.plates {
            match slicer_layout::settle_tower(&document, &[], &plate.id) {
                Ok(None) => println!("fits"),
                Ok(Some(slicer_editor::Command::ChangeSettings { set, .. })) => println!("moved\t{:?}\t{set:?}\t{path}", slicer_layout::towers(&document, plate)),
                Ok(Some(_)) => println!("other"),
                Err(problem) => println!("no place\t{problem:?}\t{:?}\t{path}", slicer_layout::towers(&document, plate)),
            }
        }
    }
}
