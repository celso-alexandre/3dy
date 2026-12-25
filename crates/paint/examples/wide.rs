use std::path::Path;
use std::time::Instant;

use slicer_model::PartKind;
use slicer_paint::{Pull, Stroke, Surface, canvas, spread};

fn walk(surface: &Surface, far: f32) -> Vec<u32> {
    let mut at = surface.centers.len() / 3;
    let start = surface.centers[at];
    let mut found = vec![at as u32];
    while surface.centers[at][2] - start[2] < far && found.len() < 20_000 {
        let next = surface.links(at).iter().map(|link| link.other as usize).filter(|other| !found.contains(&(*other as u32))).max_by(|a, b| surface.centers[*a][2].total_cmp(&surface.centers[*b][2]));
        let Some(next) = next else { break };
        at = next;
        found.push(at as u32);
    }
    found
}

fn main() {
    for path in std::io::stdin().lines().map_while(Result::ok) {
        let Some(document) = slicer_package::Package::read(Path::new(&path)).ok().and_then(|package| slicer_threemf::load(package).ok()).map(|loaded| loaded.document) else { continue };
        let parts = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part)));
        let Some((object, part)) = parts.filter(|(_, part)| part.kind == PartKind::Normal).max_by_key(|(_, part)| part.mesh.triangles.len()) else { continue };
        let surface = Surface::new(&part.mesh);
        let own = part.color.unwrap_or(object.color).0;
        let mut shades = canvas::read(&surface, &part.paint.color);
        shades.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
        let height = surface.vertices.iter().map(|vertex| vertex[2]).fold(f32::MIN, f32::max) - surface.vertices.iter().map(|vertex| vertex[2]).fold(f32::MAX, f32::min);
        for (share, reach) in [(0.013, 0.8), (0.03, 0.8), (0.12, 0.0), (0.25, 0.0)] {
            let points: Vec<_> = walk(&surface, height * reach).into_iter().map(|face| (face, surface.centers[face as usize])).collect();
            let stroke = Stroke { points, radius: height * share, color: 9 };
            let mut times: Vec<f64> = (0..5)
                .map(|_| {
                    let clock = Instant::now();
                    std::hint::black_box(spread(&surface, &shades, &stroke, &Pull::default()));
                    clock.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            let changed = spread(&surface, &shades, &stroke, &Pull::default());
            let sum = changed.iter().fold(0_u64, |hash, (face, shades)| hash.wrapping_mul(31).wrapping_add(u64::from(*face) ^ u64::from(u32::from_le_bytes(*shades))));
            println!("{} faces, radius {share} long {reach}: {:.0} ms, {} changed, {sum:x}", surface.areas.len(), times[2], changed.len());
        }
    }
}
