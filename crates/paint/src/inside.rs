use std::collections::HashMap;

use crate::cleanup::main_shade;
use crate::parts::Parts;
use crate::stroke::Shades;
use crate::surface::{NONE, Surface};

const LARGEST: f32 = 30.0;
const LARGEST_SHARE: f32 = 0.0012;
const LARGEST_FEATURE_SHARE: f32 = 0.05;
const LEAST: f32 = 0.3;
const LEAST_FEATURE: f32 = 2.0;
const CARVED: f32 = 0.56;
const ROUND: f32 = 0.66;
const LEAST_EYE: f32 = 1.0;
const DISC: f32 = 0.8;
const ALIKE: f32 = 0.7;
const EYES_APART: f32 = 20.0;
const DRAWN: f32 = 0.14;
const HELD: f32 = 0.7;
const CUT: f32 = 4.0;
const CREASE: f32 = 0.3;
const MOST_TORN_OFF: f32 = 0.1;
const FEATURES: usize = 2;
const PATCHES: usize = 4;
const LOOKS: usize = 6;

#[derive(Clone, Debug, PartialEq)]
pub struct Inside {
    pub patches: Vec<Vec<u32>>,
    pub area: f32,
    pub color: u8,
}

struct Patch {
    faces: Vec<u32>,
    area: f32,
    is_meant: bool,
}

fn has_eyes(surface: &Surface, kind: &[u8], patches: &[&Patch]) -> bool {
    let round = patches.iter().filter_map(|patch| {
        let mut middle = [0.0_f32; 3];
        for face in &patch.faces {
            let share = surface.areas[*face as usize] / patch.area.max(1e-12);
            middle = std::array::from_fn(|axis| middle[axis] + surface.centers[*face as usize][axis] * share);
        }
        let reach = patch.faces.iter().map(|face| away(surface.centers[*face as usize], middle)).fold(0.0, f32::max);
        let disc = std::f32::consts::PI * reach * reach;
        (patch.area > disc * DISC).then_some((middle, patch.area, kind[patch.faces[0] as usize]))
    });
    let round: Vec<_> = round.collect();
    round.iter().enumerate().any(|(at, (middle, area, color))| {
        round[..at].iter().any(|(other, size, own)| {
            let is_alike = own == color && size.min(*area) > ALIKE * size.max(*area);
            is_alike && away(*middle, *other) < EYES_APART * (size.max(*area) / std::f32::consts::PI).sqrt()
        })
    })
}

fn away(first: [f32; 3], second: [f32; 3]) -> f32 {
    (0..3).map(|axis| (first[axis] - second[axis]).powi(2)).sum::<f32>().sqrt()
}

fn carved(plain: &Parts, surface: &Surface, faces: &[u32], area: f32, mark: &mut [bool]) -> f32 {
    faces.iter().for_each(|face| mark[*face as usize] = true);
    let mut best = 0.0_f32;
    for look in 0..LOOKS {
        for node in plain.stops(faces[faces.len() * look / LOOKS] as usize) {
            let own = plain.areas[node as usize];
            if own > area * 4.0 {
                break;
            }
            if own > area * 0.2 {
                let both: f32 = plain.members(node).iter().filter(|face| mark[**face as usize]).map(|face| surface.areas[*face as usize]).sum();
                best = best.max(both / (own + area - both).max(1e-12));
            }
        }
    }
    faces.iter().for_each(|face| mark[*face as usize] = false);
    best
}

pub fn inside(plain: &Parts, surface: &Surface, shades: &[Shades], open: impl Fn(u32) -> bool, clicked: u32, scale: f32) -> Option<Inside> {
    let kind: Vec<u8> = shades.iter().map(main_shade).collect();
    let color = *kind.get(clicked as usize)?;
    let mut group = vec![NONE; kind.len()];
    group[clicked as usize] = 0;
    let (mut host, mut at) = (vec![clicked], 0);
    while at < host.len() {
        for link in surface.links(host[at] as usize) {
            if group[link.other as usize] == NONE && kind[link.other as usize] == color {
                group[link.other as usize] = 0;
                host.push(link.other);
            }
        }
        at += 1;
    }
    let square = scale * scale;
    let whole: f32 = host.iter().map(|face| surface.areas[*face as usize]).sum();
    let most = (whole * LARGEST_SHARE).min(LARGEST / square.max(1e-12));
    let mut mark = vec![false; kind.len()];
    let mut patches: Vec<Patch> = Vec::new();
    let mut number = 0;
    for face in &host {
        for start in surface.links(*face as usize).iter().map(|link| link.other) {
            if group[start as usize] != NONE {
                continue;
            }
            number += 1;
            group[start as usize] = number;
            let (mut faces, mut at, mut area, mut border, mut is_inside) = (vec![start], 0, 0.0, 0.0, true);
            while at < faces.len() {
                let own = faces[at] as usize;
                area += surface.areas[own];
                for link in surface.links(own) {
                    match group[link.other as usize] {
                        0 => border += link.length,
                        NONE if kind[link.other as usize] == color => is_inside = false,
                        NONE => {
                            group[link.other as usize] = number;
                            faces.push(link.other);
                        }
                        _ => {}
                    }
                }
                at += 1;
            }
            if !is_inside || area > whole * LARGEST_FEATURE_SHARE || border <= 0.0 {
                continue;
            }
            let roundness = 4.0 * std::f32::consts::PI * area / (border * border);
            let is_small = area * square < LEAST;
            let is_meant = !faces.iter().all(|face| open(*face)) || !is_small && (roundness > ROUND || roundness < DRAWN || carved(plain, surface, &faces, area, &mut mark) > CARVED);
            patches.push(Patch { faces, area, is_meant });
        }
    }
    let mut seen: Vec<bool> = group.iter().map(|group| *group == 0).collect();
    patches.iter().flat_map(|patch| &patch.faces).for_each(|face| seen[*face as usize] = true);
    let features = patches.iter().filter(|patch| patch.is_meant && patch.area * square > LEAST_FEATURE).count();
    let has_eyes = has_eyes(surface, &kind, &patches.iter().filter(|patch| patch.area * square >= LEAST_EYE).collect::<Vec<_>>());
    patches.retain(|patch| !patch.is_meant && patch.area <= most);
    let torn = patches.iter().filter(|patch| patch.area * square >= LEAST).count();
    if has_eyes || features >= FEATURES || torn < PATCHES {
        return None;
    }
    let holds = |node: u32| {
        let members = plain.members(node);
        let own: f32 = members.iter().filter(|face| group[**face as usize] == 0).map(|face| surface.areas[*face as usize]).sum();
        own > HELD * plain.areas[node as usize]
    };
    let mut known: HashMap<u32, bool> = HashMap::new();
    for start in host.iter().flat_map(|face| surface.links(*face as usize)).map(|link| link.other) {
        if seen[start as usize] {
            continue;
        }
        let stops = plain.stops(start as usize);
        let is_holder = |node: &u32| plain.areas[*node as usize] > most * CUT && plain.is_clear(*node);
        let Some(node) = stops.into_iter().find(is_holder).filter(|node| *known.entry(*node).or_insert_with(|| holds(*node))) else { continue };
        plain.members(node).iter().for_each(|face| mark[*face as usize] = true);
        let (mut faces, mut at, mut area, mut border, mut torn_off) = (vec![start], 0, 0.0, 0.0, 0.0);
        seen[start as usize] = true;
        while at < faces.len() {
            area += surface.areas[faces[at] as usize];
            for link in surface.links(faces[at] as usize) {
                let other = link.other as usize;
                if group[other] == 0 || !mark[other] {
                    border += link.length;
                    torn_off += if group[other] != 0 && link.bend.abs() < CREASE { link.length } else { 0.0 };
                } else if !seen[other] {
                    seen[other] = true;
                    faces.push(link.other);
                }
            }
            at += 1;
        }
        plain.members(node).iter().for_each(|face| mark[*face as usize] = false);
        if torn_off <= border * MOST_TORN_OFF && (LEAST / square..=most * CUT).contains(&area) && faces.iter().all(|face| open(*face)) && carved(plain, surface, &faces, area, &mut mark) <= CARVED {
            patches.push(Patch { faces, area, is_meant: false });
        }
    }
    let area = patches.iter().map(|patch| patch.area).sum();
    Some(Inside { patches: patches.into_iter().map(|patch| patch.faces).collect(), area, color })
}

#[cfg(test)]
mod tests {
    use slicer_model::Mesh;

    use super::*;

    fn ball() -> Surface {
        const AROUND: u32 = 240;
        const ROWS: u32 = 120;
        let mut mesh = Mesh::default();
        for ring in 0..=ROWS {
            let (sine, cosine) = (0.02 + ring as f32 / ROWS as f32 * (std::f32::consts::PI - 0.04)).sin_cos();
            mesh.vertices.extend((0..AROUND).map(|step| (step as f32 / AROUND as f32 * std::f32::consts::TAU).sin_cos()).map(|(y, x)| [40.0 * sine * x, 40.0 * sine * y, 40.0 * cosine]));
        }
        for index in 0..ROWS * AROUND {
            let next = index / AROUND * AROUND + (index + 1) % AROUND;
            mesh.triangles.extend([[index, next + AROUND, next], [index, index + AROUND, next + AROUND]]);
        }
        Surface::new(&mesh)
    }

    #[test]
    fn torn_patches_are_offered_and_eyes_and_finished_paint_are_not() {
        let surface = ball();
        let plain = Parts::new(&surface, None);
        let around = |face: usize, turn: f32| {
            let [x, y, z] = surface.centers[face];
            ((y.atan2(x) - turn).sin().atan2((y.atan2(x) - turn).cos()) * 40.0, z)
        };
        let torn = |face: usize, count: usize| (0..count).any(|at| {
            let (across, up) = around(face, at as f32 * 0.9);
            across.abs() < 5.0 && (up - (across * 0.6).sin() * 0.8).abs() < 1.1
        });
        let eye = |face: usize| [2.7, 3.1].into_iter().any(|turn| {
            let (across, up) = around(face, turn);
            across.hypot(up - 15.0) < 2.4
        });
        let look = |is_other: &dyn Fn(usize) -> bool| (0..surface.centers.len()).map(|face| [if is_other(face) { 2 } else { 1 }; 4]).collect::<Vec<Shades>>();
        let clicked = (0..surface.centers.len()).find(|face| surface.centers[*face][2] < -30.0).unwrap() as u32;
        let ask = |shades: &[Shades], open: &dyn Fn(u32) -> bool| inside(&plain, &surface, shades, open, clicked, 1.0);
        let found = ask(&look(&|face| torn(face, 6)), &|_| true).unwrap();
        assert_eq!((found.patches.len(), found.color), (6, 1));
        assert!(found.patches.iter().flatten().all(|face| torn(*face as usize, 6)));
        assert_eq!(ask(&look(&|face| torn(face, 3)), &|_| true), None);
        assert_eq!(ask(&look(&|face| torn(face, 6) || eye(face)), &|_| true), None);
        assert_eq!(ask(&look(&eye), &|_| true), None);
        let first = |face: u32| around(face as usize, 0.0).0.abs() < 6.0;
        assert_eq!(ask(&look(&|face| torn(face, 6)), &|face| !first(face)).unwrap().patches.len(), 5);
    }
}
