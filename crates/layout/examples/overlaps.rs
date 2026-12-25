use std::path::Path;
use std::time::Instant;

fn main() {
    for path in std::io::stdin().lines().map_while(Result::ok) {
        let Ok(package) = slicer_package::Package::read(Path::new(&path)) else { continue };
        let Ok(loaded) = slicer_threemf::load(package) else { continue };
        let start = Instant::now();
        let (mut pairs, mut pieces) = (0, 0);
        for plate in &loaded.document.plates {
            pairs += slicer_layout::overlapping(&loaded.document, &plate.id).len();
            pieces += plate.placements.len();
        }
        println!("{pairs}\t{pieces}\t{} ms", start.elapsed().as_millis());
    }
}
