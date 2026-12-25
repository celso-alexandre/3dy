use std::path::Path;

use slicer_model::PartKind;
use slicer_paint::{Cleanup, Parts, Shades, Surface, canvas, clean_with, main_shade};

fn main() {
    for path in std::io::stdin().lines().map_while(Result::ok) {
        let Some(document) = slicer_package::Package::read(Path::new(&path)).ok().and_then(|package| slicer_threemf::load(package).ok()).map(|loaded| loaded.document) else { continue };
        let Some(placement) = document.plates.iter().flat_map(|plate| &plate.placements).find(|placement| document.objects.get(&placement.object).is_some_and(|object| object.parts.iter().any(|part| !part.paint.color.is_empty()))) else { continue };
        let object = &document.objects[&placement.object];
        let Some(part) = object.parts.iter().filter(|part| part.kind == PartKind::Normal && !part.paint.color.is_empty()).max_by_key(|part| part.mesh.triangles.len()) else { continue };
        let surface = Surface::new(&part.mesh);
        let base = part.color.filter(|color| color.0 != 0).unwrap_or(object.color).0;
        let slot = |shade: u8| placement.color_map.get(&slicer_model::ColorId(if shade == 0 { base } else { shade })).map_or(shade, |slot| slot.0 + 1);
        let shades: Vec<Shades> = canvas::read(&surface, &part.paint.color).into_iter().map(|shades| shades.map(slot)).collect();
        let mut colors: Vec<u8> = shades.iter().map(main_shade).collect();
        colors.sort_unstable();
        colors.dedup();
        let size = (0..3).map(|row| (0..3).map(|axis| placement.transform.0[row * 3 + axis].powi(2)).sum::<f64>().sqrt()).product::<f64>().cbrt() as f32;
        let usual = Cleanup::default();
        let settings = Cleanup { speck: usual.speck / (size * size), smooth: 0.0, thinnest: usual.thinnest / size, least_thin: usual.least_thin / (size * size), widen: false };
        let clock = std::time::Instant::now();
        let mut merges: Vec<Option<(u8, u8)>> = vec![None];
        if std::env::args().any(|argument| argument == "merged") {
            merges.extend(colors.iter().flat_map(|from| colors.iter().filter(move |to| *to != from).map(move |to| Some((*from, *to)))));
        }
        for merge in merges {
            let shades: Vec<Shades> = shades.iter().map(|shades| shades.map(|shade| merge.filter(|(from, _)| *from == shade).map_or(shade, |(_, to)| to))).collect();
            let kinds: Vec<u8> = shades.iter().map(main_shade).collect();
            let parts = Parts::new(&surface, Some(&kinds));
            let once = clean_with(&surface, &shades, &settings, Some(&parts));
            let kinds: Vec<u8> = once.shades.iter().map(main_shade).collect();
            let twice = clean_with(&surface, &once.shades, &settings, Some(&Parts::new(&surface, Some(&kinds))));
            let same = clean_with(&surface, &once.shades, &settings, Some(&parts));
            let idle = once.specks.iter().filter(|found| main_shade(&shades[found.face as usize]) == main_shade(&once.shades[found.face as usize])).count();
            let patches: Vec<String> = once.patches.iter().map(|patch| format!("{:.0} mm2 of {} on {} at z {:.0}", patch.found.area * size * size, patch.found.color, patch.holder, patch.found.center[2] * size)).collect();
            println!("ROW {merge:?} counted {} idle {idle} left {} left with the same parts {} {} ms large {patches:?}", once.specks.len(), twice.specks.len(), same.specks.len(), clock.elapsed().as_millis());
        }
    }
}
