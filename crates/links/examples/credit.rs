use std::collections::BTreeMap;
use std::path::Path;

use slicer_links::Credit;

fn main() {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for path in std::env::args().skip(1) {
        let found = match Credit::read(Path::new(&path)) {
            Ok(Some(credit)) => format!("{:?} | {}", credit.selling(), credit.license),
            Ok(None) => "own file".to_owned(),
            Err(_) => "unreadable".to_owned(),
        };
        *counts.entry(found).or_default() += 1;
    }
    counts
        .iter()
        .for_each(|(found, count)| println!("{count}\t{found}"));
}
