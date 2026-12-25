use std::collections::HashMap;

use slicer_model::Mesh;

use crate::vector::{Point, add, bend, cross, dot, fill, length, scale, subtract, unit};

pub const NONE: u32 = u32::MAX;
const SMOOTHING: usize = 6;
const SHARPNESS: f32 = 0.35;
const FINEST: f32 = 0.7;
const DEEPEST: u8 = 6;
const MOST_PIECES: usize = 600_000;

#[derive(Clone, Copy, Debug, Default)]
pub struct Link {
    pub other: u32,
    pub length: f32,
    pub bend: f32,
}

pub struct Surface {
    pub owners: Vec<u32>,
    pub depths: Vec<u8>,
    pub vertices: Vec<Point>,
    pub corners: Vec<[u32; 3]>,
    pub areas: Vec<f32>,
    pub centers: Vec<Point>,
    pub normals: Vec<Point>,
    pub shells: Vec<u32>,
    pub shell_count: usize,
    starts: Vec<u32>,
    links: Vec<Link>,
}

fn weld(positions: &[Point]) -> Vec<u32> {
    let size = (positions.len() * 2).next_power_of_two().max(8);
    let mut table = vec![NONE; size];
    let mut same = Vec::with_capacity(positions.len());
    for (index, position) in positions.iter().enumerate() {
        let bits = position.map(|value| u64::from((value + 0.0).to_bits()));
        let mut hash = (bits[0] ^ bits[1].rotate_left(21) ^ bits[2].rotate_left(42)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        hash ^= hash >> 32;
        let mut at = hash as usize & (size - 1);
        same.push(loop {
            match table[at] {
                NONE => {
                    table[at] = index as u32;
                    break index as u32;
                }
                other if positions[other as usize] == *position => break other,
                _ => at = (at + 1) & (size - 1),
            }
        });
    }
    same
}

type Middles = HashMap<u32, (u32, u32)>;

struct Pieces {
    owners: Vec<u32>,
    depths: Vec<u8>,
    vertices: Vec<Point>,
    corners: Vec<[u32; 3]>,
    middles: Middles,
}

fn depth(longest: f32, finest: f32) -> u8 {
    if longest > finest { (longest / finest).log2().ceil().min(f32::from(DEEPEST)) as u8 } else { 0 }
}

fn divide(mesh: &Mesh) -> Pieces {
    let count = mesh.vertices.len() as u32;
    let whole = |triangle: &[u32; 3]| if triangle.iter().all(|vertex| *vertex < count) { *triangle } else { [0; 3] };
    let longest = fill(if count == 0 { 0 } else { mesh.triangles.len() }, |index| {
        let [a, b, c] = whole(&mesh.triangles[index]).map(|vertex| mesh.vertices[vertex as usize]);
        length(subtract(a, b)).max(length(subtract(b, c))).max(length(subtract(c, a)))
    });
    let mut finest = FINEST;
    let most = longest.len().max(MOST_PIECES);
    while longest.iter().map(|longest| 1usize << (2 * depth(*longest, finest))).sum::<usize>() > most * 5 / 4 {
        finest *= 1.25;
    }
    let mut pieces = Pieces {
        owners: Vec::new(),
        depths: longest.iter().map(|longest| depth(*longest, finest)).collect(),
        vertices: mesh.vertices.clone(),
        corners: Vec::new(),
        middles: HashMap::new(),
    };
    let mut halves = Vec::new();
    for (index, longest) in longest.iter().enumerate() {
        split(&mut pieces, &mut halves, whole(&mesh.triangles[index]), depth(*longest, finest), index as u32);
    }
    let same = weld(&pieces.vertices);
    for vertex in pieces.corners.iter_mut().flatten() {
        *vertex = same[*vertex as usize];
    }
    pieces.middles = halves
        .into_iter()
        .map(|(middle, a, b): (u32, u32, u32)| (same[middle as usize], (same[a as usize], same[b as usize])))
        .collect();
    pieces
}

fn split(pieces: &mut Pieces, halves: &mut Vec<(u32, u32, u32)>, corners: [u32; 3], depth: u8, owner: u32) {
    if depth == 0 {
        pieces.corners.push(corners);
        pieces.owners.push(owner);
        return;
    }
    let [v0, v1, v2] = corners;
    let mut middle = |a: u32, b: u32| {
        let point = scale(add(pieces.vertices[a as usize], pieces.vertices[b as usize]), 0.5);
        pieces.vertices.push(point);
        let new = pieces.vertices.len() as u32 - 1;
        halves.push((new, a, b));
        new
    };
    let (a, b, c) = (middle(v1, v0), middle(v2, v1), middle(v0, v2));
    for child in [[a, b, c], [b, v2, c], [a, v1, b], [v0, a, c]] {
        split(pieces, halves, child, depth - 1, owner);
    }
}

fn joined(vertices: usize, triangles: &[[u32; 3]], middles: &Middles) -> Vec<(u32, u32)> {
    let whole = |a: u32, b: u32| {
        let inside = |middle: u32, end: u32| middles.get(&middle).copied().filter(|(p, q)| *p == end || *q == end);
        inside(a, b).or_else(|| inside(b, a))
    };
    let each = |triangle: &[u32; 3], visit: &mut dyn FnMut(u32, u32, u32)| {
        for side in 0..3 {
            let mut edge = (triangle[side], triangle[(side + 1) % 3]);
            for level in 0..=u32::from(DEEPEST) {
                if edge.0 != edge.1 {
                    visit(edge.0.min(edge.1), edge.0.max(edge.1), level.min(1));
                }
                let Some(next) = (!middles.is_empty()).then(|| whole(edge.0, edge.1)).flatten() else { break };
                edge = next;
            }
        }
    };
    let mut starts = vec![0u32; vertices + 1];
    for triangle in triangles {
        each(triangle, &mut |low, _, _| starts[low as usize + 1] += 1);
    }
    for index in 1..starts.len() {
        starts[index] += starts[index - 1];
    }
    let mut next = starts.clone();
    let mut entries = vec![(0u32, 0u32, 0u32); starts[vertices] as usize];
    for (index, triangle) in triangles.iter().enumerate() {
        each(triangle, &mut |low, high, level| {
            let place = &mut next[low as usize];
            entries[*place as usize] = (high, level, index as u32);
            *place += 1;
        });
    }
    let mut pairs = Vec::with_capacity(triangles.len() * 3);
    for vertex in 0..vertices {
        let bucket = &mut entries[starts[vertex] as usize..starts[vertex + 1] as usize];
        bucket.sort_unstable();
        for group in bucket.chunk_by(|a, b| a.0 == b.0) {
            for (index, (_, level, face)) in group.iter().enumerate().take(4) {
                for (_, _, other) in group[index + 1..].iter().filter(|_| *level == 0).filter(|(_, _, other)| other != face) {
                    pairs.extend([(*face, *other), (*other, *face)]);
                }
            }
        }
    }
    pairs
}

impl Surface {
    pub fn new(mesh: &Mesh) -> Self {
        let Pieces { owners, depths, vertices, corners, middles } = divide(mesh);
        let size = corners.len();
        let points = |index: usize| corners[index].map(|vertex| vertices[vertex as usize]);
        let pairs = joined(vertices.len(), &corners, &middles);
        let mut starts = vec![0u32; size + 1];
        for (face, _) in &pairs {
            starts[*face as usize + 1] += 1;
        }
        for index in 1..starts.len() {
            starts[index] += starts[index - 1];
        }
        let mut next = starts.clone();
        let mut links = vec![Link::default(); pairs.len()];
        for (face, other) in pairs {
            links[next[face as usize] as usize].other = other;
            next[face as usize] += 1;
        }
        for face in 0..size {
            links[starts[face] as usize..starts[face + 1] as usize].sort_unstable_by_key(|link| link.other);
        }
        let centers = fill(size, |index| {
            let [a, b, c] = points(index);
            scale(add(add(a, b), c), 1.0 / 3.0)
        });
        let raw = fill(size, |index| {
            let [a, b, c] = points(index);
            scale(cross(subtract(b, a), subtract(c, a)), 0.5)
        });
        let areas = fill(size, |index| length(raw[index]));
        let around = |index: usize| &links[starts[index] as usize..starts[index + 1] as usize];
        let mut normals = fill(size, |index| unit(raw[index]));
        for _ in 0..SMOOTHING {
            normals = fill(size, |index| {
                let own = normals[index];
                let mut total = scale(own, areas[index]);
                for link in around(index) {
                    let normal = normals[link.other as usize];
                    let away = 1.0 - dot(own, normal);
                    let weight = areas[link.other as usize] * (-away / (SHARPNESS * SHARPNESS)).exp();
                    total = add(total, scale(normal, weight));
                }
                unit(total)
            });
        }
        let faces = {
            let mut faces = vec![0u32; links.len()];
            for face in 0..size {
                faces[starts[face] as usize..starts[face + 1] as usize].fill(face as u32);
            }
            faces
        };
        let links = fill(links.len(), |index| {
            let (face, other) = (faces[index] as usize, links[index].other as usize);
            let edge = shared(points(face), points(other), corners[face], corners[other]);
            Link { other: other as u32, length: edge, bend: bend(normals[face], normals[other], centers[face], centers[other]) }
        });
        let (shells, shell_count) = shells(&starts, &links);
        Self { owners, depths, vertices, corners, areas, centers, normals, shells, shell_count, starts, links }
    }

    pub fn links(&self, face: usize) -> &[Link] {
        &self.links[self.starts[face] as usize..self.starts[face + 1] as usize]
    }
}

fn shared(points: [Point; 3], others: [Point; 3], corners: [u32; 3], known: [u32; 3]) -> f32 {
    let mut least = f32::INFINITY;
    for side in 0..3 {
        let (a, b) = (corners[side], corners[(side + 1) % 3]);
        if known.contains(&a) && known.contains(&b) {
            return length(subtract(points[side], points[(side + 1) % 3]));
        }
        least = least.min(length(subtract(points[side], points[(side + 1) % 3])));
        least = least.min(length(subtract(others[side], others[(side + 1) % 3])));
    }
    least
}

fn shells(starts: &[u32], links: &[Link]) -> (Vec<u32>, usize) {
    let mut shells = vec![NONE; starts.len() - 1];
    let mut count = 0;
    let mut open = Vec::new();
    for start in 0..shells.len() {
        if shells[start] != NONE {
            continue;
        }
        shells[start] = count;
        open.push(start);
        while let Some(at) = open.pop() {
            for link in &links[starts[at] as usize..starts[at + 1] as usize] {
                if shells[link.other as usize] == NONE {
                    shells[link.other as usize] = count;
                    open.push(link.other as usize);
                }
            }
        }
        count += 1;
    }
    (shells, count as usize)
}
