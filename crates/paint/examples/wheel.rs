use std::path::Path;

use slicer_model::PartKind;
use slicer_paint::{Cleanup, Parts, Reaching, Surface, canvas, clean, main_shade};

fn regions(surface: &Surface, kind: &[u8]) -> Vec<Vec<u32>> {
    let mut seen = vec![false; kind.len()];
    let mut found = Vec::new();
    for start in 0..kind.len() {
        if std::mem::replace(&mut seen[start], true) {
            continue;
        }
        let (mut region, mut at) = (vec![start as u32], 0);
        while at < region.len() {
            for link in surface.links(region[at] as usize) {
                let other = link.other as usize;
                if !seen[other] && kind[other] == kind[start] {
                    seen[other] = true;
                    region.push(link.other);
                }
            }
            at += 1;
        }
        found.push(region);
    }
    found
}

#[derive(Default)]
struct Sums {
    clicks: f32,
    best: f32,
    spill: f32,
    whole: f32,
    until: f32,
    steps: f32,
    largest_step: f32,
}

impl Sums {
    fn add(&mut self, stops: &[(f32, f32)], region: f32, total: f32) {
        self.clicks += 1.0;
        let overlap = |(area, inside): &(f32, f32)| inside / (area + region - inside);
        self.best += stops.iter().map(overlap).fold(0.0, f32::max);
        let covers = stops.iter().position(|(_, inside)| *inside > region * 0.8).unwrap_or(stops.len() - 1);
        self.spill += ((stops[covers].0 - stops[covers].1) / region).min(10.0);
        self.whole += f32::from(u8::from(stops[covers].0 > total * 0.9));
        let small = stops.iter().position(|(area, _)| *area > total * 0.003).unwrap_or(0);
        self.until += covers.saturating_sub(small) as f32;
        self.steps += stops.len() as f32;
        self.largest_step += stops.windows(2).map(|pair| (pair[1].0 - pair[0].0) / total).fold(0.0, f32::max);
    }

    fn show(&self, name: &str) {
        let share = |sum: f32| sum / self.clicks;
        println!("ROW {name}: clicks {} best overlap {:.3} other area when 80% is covered {:.2} whole piece {:.3} steps until then {:.1} all steps {:.1} largest step {:.2}", self.clicks, share(self.best), share(self.spill), share(self.whole), share(self.until), share(self.steps), share(self.largest_step));
    }
}

fn main() {
    let mut wishes = Vec::new();
    for text in std::env::args().skip(1) {
        let mut reaching = Reaching::default();
        for (name, value) in text.split(',').filter_map(|pair| pair.split_once('=')) {
            let value: f32 = value.parse().expect("number");
            match name {
                "segments" => reaching.segments = value as usize,
                "growth" => reaching.least_growth = value,
                "neck" => reaching.neck = value,
                "smooth" => reaching.smooth = value,
                "torn" => reaching.torn = value,
                "near" => reaching.near = value,
                "size" => reaching.size = value,
                _ => reaching.flat = value,
            }
        }
        wishes.push((text, reaching));
    }
    let mut tree = Sums::default();
    let mut sums: Vec<Sums> = wishes.iter().map(|_| Sums::default()).collect();
    for path in std::io::stdin().lines().map_while(Result::ok) {
        let path = path.rsplit('\t').next().unwrap_or_default();
        let Some(document) = slicer_package::Package::read(Path::new(path)).ok().and_then(|package| slicer_threemf::load(package).ok()).map(|loaded| loaded.document) else { continue };
        let parts = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part)));
        let Some((object, part)) = parts.filter(|(_, part)| part.kind == PartKind::Normal && !part.paint.color.is_empty()).max_by_key(|(_, part)| part.mesh.triangles.len()) else { continue };
        if part.mesh.triangles.len() > 900_000 {
            continue;
        }
        let surface = Surface::new(&part.mesh);
        let own = part.color.unwrap_or(object.color).0;
        let mut shades = canvas::read(&surface, &part.paint.color);
        shades.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
        let kind: Vec<u8> = clean(&surface, &shades, &Cleanup::default()).shades.iter().map(main_shade).collect();
        let total: f32 = surface.areas.iter().sum();
        let plain = Parts::new(&surface, None);
        let made: Vec<Parts> = wishes.iter().map(|_| Parts::new(&surface, None)).collect();
        for region in regions(&surface, &kind) {
            let area: f32 = region.iter().map(|face| surface.areas[*face as usize]).sum();
            if !(total * 0.01..total * 0.6).contains(&area) {
                continue;
            }
            let mut is_own = vec![false; kind.len()];
            region.iter().for_each(|face| is_own[*face as usize] = true);
            let measure = |members: &mut dyn Iterator<Item = &u32>| members.fold((0.0, 0.0), |sum, face| (sum.0 + surface.areas[*face as usize], sum.1 + if is_own[*face as usize] { surface.areas[*face as usize] } else { 0.0 }));
            for click in 0..3 {
                let face = region[region.len() * (2 * click + 1) / 6] as usize;
                let list = plain.stops(face);
                let stands_out = |at: usize| list.get(at + 1).map_or(0.0, |next| plain.costs[*next as usize] / plain.costs[list[at] as usize].max(1e-9));
                let fits = (0..list.len()).filter(|at| (total * 0.003..total * 0.08).contains(&plain.areas[list[*at] as usize]));
                let natural = fits.max_by(|a, b| stands_out(*a).total_cmp(&stands_out(*b))).map(|at| list[at]);
                let stops: Vec<_> = plain.stops(face).iter().map(|stop| measure(&mut plain.members(*stop).iter())).collect();
                tree.add(&stops, area, total);
                for ((parts, (_, reaching)), sums) in made.iter().zip(&wishes).zip(&mut sums) {
                    let stops: Vec<_> = parts.reach_with(face, natural, reaching).iter().map(|stop| measure(&mut parts.reached(stop))).collect();
                    sums.add(&stops, area, total);
                }
            }
        }
    }
    tree.show("tree");
    wishes.iter().zip(&sums).for_each(|((name, _), sums)| sums.show(name));
}
