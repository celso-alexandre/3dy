use slicer_editor::{Command, shape_change};
use slicer_model::{Document, Object, PartKind, PlacementId, Transform};

use crate::side::{self, Side};
use crate::vector::{Matrix, Point, add, area_vector, dot, length, multiply, scale, subtract, turn, turning, unit};

const DOWN: Point = [0.0, 0.0, -1.0];
const SAME_FACE: f64 = 0.86;

pub(crate) fn linear(transform: &Transform) -> Matrix {
    std::array::from_fn(|index| transform.0[index])
}

pub(crate) fn placed(point: [f32; 3], transform: &Transform) -> Point {
    let point = turn(point.map(f64::from), &linear(transform));
    std::array::from_fn(|axis| point[axis] + transform.0[9 + axis])
}

pub(crate) fn is_mirrored([a, b, c, d, e, f, g, h, i]: &Matrix) -> bool {
    a * (e * i - f * h) - b * (d * i - f * g) + c * (d * h - e * g) < 0.0
}

fn find<'a>(document: &'a Document, piece: &PlacementId) -> Option<(&'a Object, &'a Transform)> {
    let pieces = document.plates.iter().flat_map(|plate| &plate.placements).chain(&document.unplaced);
    let placement = pieces.into_iter().find(|placement| placement.id == *piece)?;
    Some((document.objects.get(&placement.object)?, &placement.transform))
}

pub fn lay_on(document: &Document, piece: &PlacementId, normal: [f64; 3]) -> Option<Command> {
    let (object, transform) = find(document, piece)?;
    let turned = multiply(&linear(transform), &turning(unit(normal)?, DOWN));
    let wanted = Transform(std::array::from_fn(|index| turned.get(index).copied().unwrap_or(transform.0[index])));
    let change = shape_change(transform, &wanted)?;
    Some(Command::Reshape { object: object.id.clone().into(), change })
}

pub fn lay_flat(document: &Document, piece: &PlacementId, part: usize, triangle: usize, reach: f64) -> Option<Command> {
    let (object, transform) = find(document, piece)?;
    let part = object.parts.get(part)?;
    let whole = |point: [f32; 3]| {
        let point = turn(placed(point, &part.transform), &linear(transform));
        std::array::from_fn(|axis| point[axis] + transform.0[9 + axis])
    };
    let corners = |triangle: &[u32; 3]| -> Option<[Point; 3]> {
        let [a, b, c] = triangle.map(|vertex| part.mesh.vertices.get(vertex as usize).copied());
        Some([whole(a?), whole(b?), whole(c?)])
    };
    let middle = |[a, b, c]: [Point; 3]| scale(add(add(a, b), c), 1.0 / 3.0);
    let clicked = corners(part.mesh.triangles.get(triangle)?)?;
    let (center, own) = (middle(clicked), unit(area_vector(clicked))?);
    let mut sum = area_vector(clicked);
    if reach > 0.0 {
        for corners in part.mesh.triangles.iter().filter_map(corners) {
            let vector = area_vector(corners);
            if length(subtract(middle(corners), center)) < reach && unit(vector).is_some_and(|normal| dot(normal, own) > SAME_FACE) {
                sum = add(sum, vector);
            }
        }
    }
    let is_inverted = is_mirrored(&multiply(&linear(&part.transform), &linear(transform)));
    lay_on(document, piece, if is_inverted { scale(sum, -1.0) } else { sum })
}

pub fn best_side(document: &Document, piece: &PlacementId) -> Option<(Command, Side)> {
    let (object, transform) = find(document, piece)?;
    let solid: Vec<_> = object.parts.iter().filter(|part| part.kind == PartKind::Normal).collect();
    let mut starts = vec![0];
    solid.iter().for_each(|part| starts.push(starts[starts.len() - 1] + part.mesh.triangles.len()));
    let corners = |index: usize| {
        let part = starts.partition_point(|start| *start <= index) - 1;
        let mesh = &solid[part].mesh;
        let mut corners = mesh.triangles[index - starts[part]].map(|vertex| turn(placed(mesh.vertices[vertex as usize], &solid[part].transform), &linear(transform)));
        if is_mirrored(&multiply(&linear(&solid[part].transform), &linear(transform))) {
            corners.swap(1, 2);
        }
        corners
    };
    let best = side::sides(starts[starts.len() - 1], corners, &[(DOWN, 0.02)]).into_iter().next()?;
    Some((lay_on(document, piece, best.down)?, best))
}

pub fn as_it_came(report: &crate::Report, object: &slicer_model::ObjectId) -> Option<Command> {
    let side = report.side.filter(|_| report.was_turned)?;
    let turned = side::onto(&side);
    let change = std::array::from_fn(|index| turned[index % 3 * 3 + index / 3]);
    Some(Command::Reshape { object: object.clone().into(), change })
}
