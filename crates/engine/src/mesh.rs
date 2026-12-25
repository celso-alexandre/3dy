use std::collections::HashMap;

use slicer_model::Mesh;

pub fn open_edges(triangles: impl Iterator<Item = [u32; 3]>) -> usize {
    let mut edges: Vec<(u64, i32)> = Vec::new();
    for triangle in triangles {
        for index in 0..3 {
            let (from, to) = (triangle[index], triangle[(index + 1) % 3]);
            let place = u64::from(from.min(to)) << 32 | u64::from(from.max(to));
            edges.push((place, if from < to { 1 } else { -1 }));
        }
    }
    edges.sort_unstable();
    edges.chunk_by(|first, second| first.0 == second.0).filter(|same| same.iter().map(|(_, way)| way).sum::<i32>() != 0).count()
}

pub fn join_corners(mesh: &Mesh) -> Option<Mesh> {
    let mut places: HashMap<[u32; 3], u32> = HashMap::with_capacity(mesh.vertices.len() / 2);
    let mut vertices = Vec::new();
    let mut moved = Vec::with_capacity(mesh.vertices.len());
    for vertex in &mesh.vertices {
        let place = *places.entry(vertex.map(|value| (value + 0.0).to_bits())).or_insert_with(|| {
            vertices.push(*vertex);
            vertices.len() as u32 - 1
        });
        moved.push(place);
    }
    if vertices.len() == mesh.vertices.len() {
        return None;
    }
    let joined = |triangle: &[u32; 3]| triangle.map(|corner| moved.get(corner as usize).copied().unwrap_or(corner));
    let before = open_edges(mesh.triangles.iter().copied());
    let after = open_edges(mesh.triangles.iter().map(joined));
    (before > 0 && after * 2 <= before).then(|| Mesh { vertices, triangles: mesh.triangles.iter().map(joined).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FACES: [[u32; 3]; 4] = [[0, 2, 1], [0, 1, 3], [1, 2, 3], [2, 0, 3]];
    const CORNERS: [[f32; 3]; 4] = [[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

    #[test]
    fn loose_triangles_become_one_closed_shape() {
        let loose = Mesh {
            vertices: FACES.iter().flatten().map(|corner| CORNERS[*corner as usize]).collect(),
            triangles: (0..4).map(|face| [face * 3, face * 3 + 1, face * 3 + 2]).collect(),
        };
        assert_eq!(open_edges(loose.triangles.iter().copied()), 12);
        let joined = join_corners(&loose).expect("joined");
        assert_eq!((joined.vertices.len(), joined.triangles.len(), open_edges(joined.triangles.iter().copied())), (4, 4, 0));
        assert_eq!(join_corners(&joined), None);
    }

    #[test]
    fn closed_shapes_that_only_touch_stay_as_they_are() {
        let mut touching = Mesh { vertices: CORNERS.to_vec(), triangles: FACES.to_vec() };
        touching.vertices.extend(CORNERS.map(|corner| corner.map(|value| -value)));
        touching.triangles.extend(FACES.map(|[a, b, c]| [a + 4, c + 4, b + 4]));
        assert_eq!(join_corners(&touching), None);
    }
}
