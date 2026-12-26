use std::sync::atomic::AtomicBool;

fn main() {
    for path in std::env::args().skip(1) {
        let start = std::time::Instant::now();
        let opened = slicer_mcp::open_project(std::path::Path::new(&path)).expect("opens");
        println!("## {path}");
        for object in opened.editor.document().objects.values() {
            for check in slicer_mcp::checks::measure(object, &AtomicBool::new(false)) {
                println!("{} | {} | {:?} | spot {:.1?} from {:.2?}", check.key(), check.content(), check.doubt, check.spot, check.from);
            }
        }
        println!("{:.1?}", start.elapsed());
    }
}
