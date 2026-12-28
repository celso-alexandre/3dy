use glam::{DVec2, DVec3};
use slicer_model::{Document, PlateId};

use crate::camera::Camera;
use crate::ink::transparent_png;
use crate::picture::{Painter, shaded};
use crate::raster::{NOTHING, Target, draw};
use crate::scene::PlateView;

const SAMPLES: usize = 2;
const BUDGET: usize = 2_000_000;

pub struct Thumbnail {
    pub size: usize,
    pub from_above: bool,
    pub has_light: bool,
}

impl Painter {
    pub fn thumbnail(&self, document: &Document, plate: &PlateId, wanted: &Thumbnail) -> Option<Vec<u8>> {
        let shapes = self.shapes(document);
        let own = document.plates.iter().find(|own| own.id == *plate)?;
        let view = PlateView::new(document, own, &shapes, &self.machines(), |_| String::new());
        if view.pieces.is_empty() {
            return None;
        }
        let side = wanted.size * SAMPLES;
        let mut camera = Camera::new(view.bounds(), DVec2::splat(wanted.size as f64));
        let corners: Vec<DVec3> = if wanted.from_above {
            view.bounds().corners().to_vec()
        } else {
            view.pieces.iter().flat_map(|piece| piece.bounds().corners()).collect()
        };
        let (yaw, pitch) = if wanted.from_above { (90.0, 90.0) } else { (65.0, 28.0) };
        camera.look(yaw, pitch, camera.limits);
        camera.frame_points(&corners, 0.04);
        let share = BUDGET / view.pieces.len();
        let targets: Vec<Target> = view
            .pieces
            .iter()
            .map(|piece| Target { geometry: &piece.shape.geometry, level: piece.shape.geometry.level_for(share), transform: piece.transform })
            .collect();
        let layer = draw(&targets, camera.view_projection(), [side, side], &|| false)?;
        let color = |cell: usize| {
            let index = layer.target[cell];
            if index == NOTHING {
                return None;
            }
            let (piece, target) = (&view.pieces[index as usize], &targets[index as usize]);
            let triangle = layer.triangle[cell] as usize;
            let slot = piece.slot(target.geometry.levels[target.level].regions[triangle]);
            let color = slot.and_then(|slot| view.rolls.get(slot)).map_or([200; 3], |roll| roll.color);
            if !wanted.has_light {
                return Some(color);
            }
            let corners = target.geometry.corners(target.level, triangle).map(|corner| target.transform.transform_point3(corner.as_dvec3()));
            let normal = (corners[1] - corners[0]).cross(corners[2] - corners[0]).normalize_or(DVec3::Z);
            Some(shaded(color, normal, (camera.eye - corners[0]).normalize_or(DVec3::Z)))
        };
        let mut pixels = Vec::with_capacity(wanted.size * wanted.size * 4);
        for (row, column) in (0..wanted.size).flat_map(|row| (0..wanted.size).map(move |column| (row, column))) {
            let cells = (0..SAMPLES * SAMPLES).map(|sample| (row * SAMPLES + sample / SAMPLES) * side + column * SAMPLES + sample % SAMPLES);
            let (mut sum, mut covered) = ([0_u32; 3], 0_u32);
            for color in cells.filter_map(color) {
                covered += 1;
                (0..3).for_each(|channel| sum[channel] += u32::from(color[channel]));
            }
            pixels.extend(sum.map(|channel| (channel / covered.max(1)) as u8));
            pixels.push((covered * 255 / (SAMPLES * SAMPLES) as u32) as u8);
        }
        transparent_png(&pixels, wanted.size).ok()
    }
}
