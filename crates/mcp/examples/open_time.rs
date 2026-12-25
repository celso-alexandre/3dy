fn main() {
    for path in std::env::args().skip(1).flat_map(|path| [path.clone(), path]) {
        let start = std::time::Instant::now();
        let result = slicer_mcp::open_project(std::path::Path::new(&path));
        println!("{:?} {:?}", start.elapsed(), result.map(|opened| (opened.notices.len(), opened.warnings.len())));
    }
}
