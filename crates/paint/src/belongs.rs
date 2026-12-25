use std::collections::HashSet;

use crate::parts::Parts;
use crate::surface::{NONE, Surface};

pub fn sits_on(plain: &Parts, surface: &Surface, kind: &[u8], faces: &[u32], holder: u8) -> bool {
    let size = |faces: &mut dyn Iterator<Item = &u32>| faces.map(|face| surface.areas[*face as usize]).sum::<f32>();
    let own: HashSet<u32> = faces.iter().copied().collect();
    let area = size(&mut faces.iter());
    let Some(widest) = faces.iter().copied().max_by(|a, b| surface.areas[*a as usize].total_cmp(&surface.areas[*b as usize])) else { return true };
    let holds = |node: &u32| {
        let members = plain.members(*node);
        *node != NONE && plain.is_clear(*node) && size(&mut members.iter().filter(|face| own.contains(face))) > area * 0.6
    };
    let Some(part) = plain.stops(widest as usize).into_iter().find(holds) else { return true };
    let color = kind[widest as usize];
    let share = |wanted: u8| size(&mut plain.members(part).iter().filter(|face| kind[**face as usize] == wanted));
    share(holder) > share(color)
}

#[cfg(test)]
mod tests {
    use slicer_model::Mesh;

    use super::*;

    #[test]
    fn a_spill_sits_on_the_other_part_and_a_part_of_its_own_does_not() {
        const AROUND: u32 = 96;
        let mut mesh = Mesh::default();
        for ring in 0..=120u32 {
            let height = ring as f32 / 120.0 * 34.0;
            let radius = (100.0 - (height - 10.0).powi(2)).max(0.0).sqrt().max((64.0 - (height - 26.0).powi(2)).max(0.0).sqrt());
            mesh.vertices.extend((0..AROUND).map(|step| (step as f32 / AROUND as f32 * std::f32::consts::TAU).sin_cos()).map(|(y, x)| [radius * x, radius * y, height]));
        }
        for index in 0..120 * AROUND {
            let next = index / AROUND * AROUND + (index + 1) % AROUND;
            mesh.triangles.extend([[index, next, next + AROUND], [index, next + AROUND, index + AROUND]]);
        }
        let surface = Surface::new(&mesh);
        let plain = Parts::new(&surface, None);
        let painted = |is_own: &dyn Fn([f32; 3]) -> bool| surface.centers.iter().map(|center| if is_own(*center) { 1 } else { 2 }).collect::<Vec<u8>>();
        let faces = |is_wanted: &dyn Fn([f32; 3]) -> bool| (0..surface.centers.len() as u32).filter(|face| is_wanted(surface.centers[*face as usize])).collect::<Vec<u32>>();
        let spill = |[x, y, z]: [f32; 3]| x > 0.0 && y.abs() < 3.0 && (12.0..18.5).contains(&z);
        let kind = painted(&|at| spill(at) || at[2] > 18.5);
        assert!(sits_on(&plain, &surface, &kind, &faces(&spill), 2));
        let chin = |[_, _, z]: [f32; 3]| (19.5..23.0).contains(&z);
        assert!(!sits_on(&plain, &surface, &painted(&|at| at[2] > 19.0), &faces(&chin), 2));
    }
}
