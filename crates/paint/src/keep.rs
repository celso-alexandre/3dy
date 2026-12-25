use slicer_model::Paint;

use crate::canvas;
use crate::cleanup::{islands, main_shade};
use crate::parts::Parts;
use crate::stroke::Shades;
use crate::surface::{NONE, Surface};

const WHOLE: u8 = 15;
const LEAST_DETAIL_AREA: f32 = 2.0;
const LARGEST_DETAIL_SHARE: f32 = 0.04;

fn quarters(is_wanted: impl Fn(usize) -> bool) -> u8 {
    (0..4).filter(|quarter| is_wanted(*quarter)).fold(0, |mask, quarter| mask | 1 << quarter)
}

pub fn finished(surface: &Surface, paint: &Paint) -> Vec<u8> {
    if paint.is_empty() {
        return vec![0; surface.areas.len()];
    }
    canvas::read(surface, paint).iter().map(|shades| quarters(|quarter| shades[quarter] != 0)).collect()
}

pub fn finish(surface: &Surface, meant: &[u8], paint: &Paint) -> Paint {
    let before = canvas::read(surface, paint);
    let wanted = |(face, old): (usize, &Shades)| -> Shades {
        std::array::from_fn(|quarter| if meant[face] & 1 << quarter == 0 { 0 } else { old[quarter].max(1) })
    };
    let after: Vec<Shades> = before.iter().enumerate().map(wanted).collect();
    canvas::write(surface, &after, &before, paint)
}

pub fn finish_changes(surface: &Surface, before: &Paint, after: &Paint, known: &Paint) -> Paint {
    let mut meant = finished(surface, known);
    let (before, after) = (canvas::read(surface, before), canvas::read(surface, after));
    for (meant, (before, after)) in meant.iter_mut().zip(before.iter().zip(&after)) {
        *meant |= quarters(|quarter| before[quarter] != after[quarter]);
    }
    finish(surface, &meant, known)
}

pub fn details(surface: &Surface, shades: &[Shades], parts: &Parts, scale: f32) -> Vec<u8> {
    let kind: Vec<u8> = shades.iter().map(main_shade).collect();
    let found = islands(surface, &kind, |_| true);
    let total: f32 = found.areas.iter().sum();
    let mut is_stain = vec![false; kind.len()];
    parts.stains(surface, &kind).iter().flat_map(|(faces, _)| faces).for_each(|face| is_stain[*face as usize] = true);
    let is_detail = |island: usize| {
        let area = found.areas[island];
        area * scale * scale >= LEAST_DETAIL_AREA && area <= total * LARGEST_DETAIL_SHARE && !is_stain[found.members[island][0] as usize]
    };
    let mut kept: Vec<bool> = (0..found.areas.len()).map(is_detail).collect();
    for island in 0..kept.len() {
        let links = || found.members[island].iter().flat_map(|face| surface.links(*face as usize)).map(|link| found.of[link.other as usize]).filter(|other| *other != island as u32);
        if !kept[island] && found.areas[island] * scale * scale < LEAST_DETAIL_AREA && links().next().is_some() {
            kept[island] = links().all(|other| other != NONE && kept[other as usize] && is_detail(other as usize));
        }
    }
    let mut mask = vec![0; kind.len()];
    for face in (0..kind.len()).filter(|face| kept[found.of[*face] as usize]) {
        mask[face] |= quarters(|quarter| shades[face][quarter] == kind[face]);
        for link in surface.links(face) {
            let other = link.other as usize;
            mask[other] |= quarters(|quarter| kind[other] != kind[face] && shades[other][quarter] == kind[face]);
        }
    }
    mask
}

pub fn open_to(surface: &Surface, shades: &[Shades], meant: &[u8], details: &[u8], clicked: u32) -> Vec<u8> {
    let start = shades.get(clicked as usize).map(main_shade);
    let detail = |face: usize| details.get(face).copied().unwrap_or(0);
    let is_on_detail = meant.get(clicked as usize) == Some(&0) && detail(clicked as usize) != 0;
    let kept: Vec<u8> = (0..meant.len())
        .map(|face| match detail(face) {
            0 => meant[face],
            detail => meant[face] | detail & quarters(|quarter| is_on_detail || Some(shades[face][quarter]) != start),
        })
        .collect();
    let mut open: Vec<u8> = kept.iter().map(|kept| !kept & WHOLE).collect();
    let Some(true) = kept.get(clicked as usize).map(|kept| *kept != 0) else { return open };
    let color = main_shade(&shades[clicked as usize]);
    let own = |face: usize| quarters(|quarter| shades[face][quarter] == color);
    let mut is_seen = vec![false; open.len()];
    is_seen[clicked as usize] = true;
    let mut found = vec![clicked];
    while let Some(face) = found.pop() {
        open[face as usize] |= own(face as usize);
        if main_shade(&shades[face as usize]) != color {
            continue;
        }
        for link in surface.links(face as usize) {
            let other = link.other as usize;
            if !is_seen[other] && kept[other] != 0 && own(other) != 0 {
                is_seen[other] = true;
                found.push(link.other);
            }
        }
    }
    open
}

pub fn painted(before: &Shades, color: u8, open: u8) -> Shades {
    std::array::from_fn(|quarter| if open & 1 << quarter != 0 { color } else { before[quarter] })
}

#[cfg(test)]
mod tests {
    use super::*;
    use slicer_model::Mesh;

    #[test]
    fn finished_paint_opens_only_to_a_click_on_it() {
        let row = 12_u32;
        let vertices = (0..(row + 1) * 2).map(|index| [(index / 2) as f32, (index % 2) as f32, 0.0]).collect();
        let triangles = (0..row).flat_map(|at| [[at * 2, at * 2 + 2, at * 2 + 1], [at * 2 + 1, at * 2 + 2, at * 2 + 3]]).collect();
        let surface = Surface::new(&Mesh { vertices, triangles });
        let count = surface.centers.len();
        let color = |face: usize| if face < 8 { 2 } else if face < 12 { 3 } else if (18..20).contains(&face) { 2 } else { 1 };
        let shades: Vec<Shades> = (0..count).map(|face| [color(face); 4]).collect();
        let meant: Vec<u8> = (0..count).map(|face| if color(face) == 1 { 0 } else { 15 }).collect();
        let open = |clicked: u32| (0..count).filter(|face| open_to(&surface, &shades, &meant, &[], clicked)[*face] == 15).collect::<Vec<_>>();
        let free: Vec<usize> = (0..count).filter(|face| color(*face) == 1).collect();
        assert_eq!(open(15), free);
        assert_eq!(open(2), (0..8).chain(free.iter().copied()).collect::<Vec<_>>());
        assert_eq!(open(9), (8..12).chain(free).collect::<Vec<_>>());
    }

    #[test]
    fn a_face_shared_by_two_colors_gives_each_only_its_own_part() {
        let surface = Surface::new(&Mesh { vertices: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [1.0, 1.0, 0.0]], triangles: vec![[0, 1, 2], [2, 1, 3]] });
        let of = |first: Shades, second: Shades| surface.owners.iter().map(|owner| if *owner == 0 { first } else { second }).collect::<Vec<_>>();
        let shades = of([2; 4], [3, 3, 2, 1]);
        let meant: Vec<u8> = surface.owners.iter().map(|owner| if *owner == 0 { 15 } else { 7 }).collect();
        let by_owner = |open: Vec<u8>, wanted: u32| surface.owners.iter().zip(open).filter(|(owner, _)| **owner == wanted).map(|(_, open)| open).collect::<Vec<_>>();
        let around = open_to(&surface, &shades, &meant, &[], u32::MAX);
        assert!(by_owner(around.clone(), 0).iter().all(|open| *open == 0) && by_owner(around, 1).iter().all(|open| *open == 8));
        let clicked = surface.owners.iter().position(|owner| *owner == 0).expect("a face") as u32;
        let direct = open_to(&surface, &shades, &meant, &[], clicked);
        assert!(by_owner(direct.clone(), 0).iter().all(|open| *open == 15));
        assert!(by_owner(direct.clone(), 1).contains(&12) && by_owner(direct, 1).iter().all(|open| *open == 8 || *open == 12));
        assert_eq!(painted(&[3, 3, 2, 1], 9, 12), [3, 3, 9, 9]);
    }

    #[test]
    fn marks_survive_as_paint_and_grow_with_changes() {
        let row = 12_u32;
        let vertices = (0..(row + 1) * 2).map(|index| [(index / 2) as f32, (index % 2) as f32, 0.0]).collect();
        let triangles = (0..row).flat_map(|at| [[at * 2, at * 2 + 2, at * 2 + 1], [at * 2 + 1, at * 2 + 2, at * 2 + 3]]).collect();
        let surface = Surface::new(&Mesh { vertices, triangles });
        let meant: Vec<u8> = (0..surface.centers.len()).map(|face| (face * 7 % 16) as u8).collect();
        let paint = finish(&surface, &meant, &Paint::default());
        assert_eq!(finished(&surface, &paint), meant);
        assert_eq!(finish(&surface, &meant, &paint), paint);
        assert_eq!(finished(&surface, &finish(&surface, &vec![0; meant.len()], &paint)), vec![0; meant.len()]);
        let mut color = Paint::default();
        color.set(3, "8");
        let grown = finished(&surface, &finish_changes(&surface, &Paint::default(), &color, &paint));
        assert!(surface.owners.iter().zip(&grown).zip(&meant).all(|((owner, grown), meant)| *grown == if *owner == 3 { 15 } else { *meant }));
    }
}
