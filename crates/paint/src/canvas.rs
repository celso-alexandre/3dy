use slicer_model::{Mesh, Paint};
use slicer_package::paint::{Node, Tree, decode, encode};

use crate::stroke::Shades;
use crate::surface::Surface;
use crate::vector::{Point, add, length, scale, subtract};

fn child(nodes: &[Node], at: usize, corners: [[f32; 3]; 3], point: [f32; 3]) -> u8 {
    let Some(Node::Split { children, special_side }) = nodes.get(at).copied() else {
        return match nodes.get(at) {
            Some(Node::Leaf(state)) => *state,
            _ => 0,
        };
    };
    let v: [[f32; 3]; 3] = std::array::from_fn(|index| corners[(usize::from(special_side) + index) % 3]);
    let middle = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|axis| (a[axis] + b[axis]) * 0.5) };
    let parts: Vec<[[f32; 3]; 3]> = match children {
        2 => {
            let m = middle(v[2], v[1]);
            vec![[m, v[2], v[0]], [v[0], v[1], m]]
        }
        3 => {
            let (m, n) = (middle(v[1], v[0]), middle(v[0], v[2]));
            vec![[v[1], v[2], n], [m, v[1], n], [v[0], m, n]]
        }
        _ => {
            let (a, b, c) = (middle(v[1], v[0]), middle(v[2], v[1]), middle(v[0], v[2]));
            vec![[a, b, c], [b, v[2], c], [a, v[1], b], [v[0], a, c]]
        }
    };
    let mut next = at + 1;
    let mut best = (f32::MIN, next, corners);
    for part in parts {
        let depth = least_share(part, point);
        if depth > best.0 {
            best = (depth, next, part);
        }
        next = after(nodes, next);
    }
    child(nodes, best.1, best.2, point)
}

fn after(nodes: &[Node], at: usize) -> usize {
    let (mut at, mut open) = (at, 1usize);
    while open > 0 {
        open -= 1;
        if let Some(Node::Split { children, .. }) = nodes.get(at) {
            open += usize::from(*children);
        }
        at += 1;
    }
    at
}

fn least_share(corners: [[f32; 3]; 3], point: [f32; 3]) -> f32 {
    let side = |a: [f32; 3], b: [f32; 3], p: [f32; 3]| (b[0] - a[0]) * (p[1] - a[1]) - (b[1] - a[1]) * (p[0] - a[0]);
    let [a, b, c] = corners;
    let whole = side(a, b, c);
    if whole == 0.0 {
        return f32::MIN;
    }
    (side(a, b, point) / whole).min(side(b, c, point) / whole).min(side(c, a, point) / whole)
}

const WHOLE: [[f32; 3]; 3] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];

fn walk(corners: [[f32; 3]; 3], depth: u8, visit: &mut impl FnMut([[f32; 3]; 3])) {
    if depth == 0 {
        return visit(corners);
    }
    let middle = |a: [f32; 3], b: [f32; 3]| -> [f32; 3] { std::array::from_fn(|axis| (a[axis] + b[axis]) * 0.5) };
    let [v0, v1, v2] = corners;
    let (a, b, c) = (middle(v1, v0), middle(v2, v1), middle(v0, v2));
    for part in [[a, b, c], [b, v2, c], [a, v1, b], [v0, a, c]] {
        walk(part, depth - 1, visit);
    }
}

pub fn read(surface: &Surface, paint: &Paint) -> Vec<Shades> {
    let trees: Vec<Tree> =
        std::iter::once(Tree::default()).chain(paint.texts().map(|text| decode(text).unwrap_or_default())).collect();
    let mut shades = Vec::with_capacity(surface.owners.len());
    for (triangle, depth) in surface.depths.iter().enumerate() {
        let nodes = trees[paint.position(triangle)].nodes();
        if nodes.len() <= 1 {
            let state = nodes.first().map_or(0, |node| if let Node::Leaf(state) = node { *state } else { 0 });
            shades.extend(std::iter::repeat_n([state; 4], 1 << (2 * depth)));
            continue;
        }
        let mut four = Vec::with_capacity(4);
        walk(WHOLE, depth + 1, &mut |[a, b, c]| {
            four.push(child(nodes, 0, WHOLE, std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0)));
            if four.len() == 4 {
                shades.push([four[0], four[1], four[2], four[3]]);
                four.clear();
            }
        });
    }
    shades
}

fn gather(shades: &[u8], nodes: &mut Vec<Node>) {
    if shades.iter().all(|shade| *shade == shades[0]) {
        return nodes.push(Node::Leaf(shades[0]));
    }
    nodes.push(Node::Split { children: 4, special_side: 0 });
    for part in shades.chunks(shades.len() / 4) {
        gather(part, nodes);
    }
}

fn text(nodes: Vec<Node>) -> String {
    if nodes == [Node::Leaf(0)] {
        return String::new();
    }
    Tree::from_nodes(nodes).map(|tree| encode(&tree)).unwrap_or_default()
}

fn centroid([a, b, c]: [[f32; 3]; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0)
}

pub fn tree(depth: u8, mut color: impl FnMut([f32; 3]) -> u8) -> String {
    let mut shades = Vec::with_capacity(1 << (2 * depth.min(DEEPEST)));
    walk(WHOLE, depth.min(DEEPEST), &mut |part| shades.push(color(centroid(part))));
    let mut nodes = Vec::new();
    gather(&shades, &mut nodes);
    text(nodes)
}

pub struct Sampler {
    trees: Vec<Tree>,
}

impl Sampler {
    pub fn new(paint: &Paint) -> Self {
        let known = paint.texts().map(|text| decode(text).unwrap_or_default());
        Self { trees: std::iter::once(Tree::default()).chain(known).collect() }
    }

    pub fn color(&self, paint: &Paint, triangle: usize, shares: [f32; 3]) -> u8 {
        child(self.trees[paint.position(triangle)].nodes(), 0, WHOLE, shares)
    }

    fn is_whole(&self, paint: &Paint, triangle: usize) -> bool {
        self.trees[paint.position(triangle)].nodes().len() <= 1
    }
}

pub fn write(surface: &Surface, shades: &[Shades], before: &[Shades], paint: &Paint) -> Paint {
    let sampler = Sampler::new(paint);
    let mut result = paint.clone();
    let mut start = 0;
    for (triangle, depth) in surface.depths.iter().enumerate() {
        let end = start + (1usize << (2 * depth));
        if shades[start..end] != before[start..end] {
            let mut nodes = Vec::new();
            if sampler.is_whole(paint, triangle) {
                gather(shades[start..end].as_flattened(), &mut nodes);
            } else {
                let mut fine = Vec::new();
                let mut leaf = start;
                walk(WHOLE, *depth, &mut |corners| {
                    if shades[leaf] == before[leaf] {
                        walk(corners, 1 + DETAIL, &mut |part| fine.push(sampler.color(paint, triangle, centroid(part))));
                    } else {
                        fine.extend(shades[leaf].iter().flat_map(|shade| std::iter::repeat_n(*shade, 1 << (2 * DETAIL))));
                    }
                    leaf += 1;
                });
                gather(&fine, &mut nodes);
            }
            result.set(triangle, &text(nodes));
        }
        start = end;
    }
    result
}

const DETAIL: u8 = 2;
const DEEPEST: u8 = 9;

pub fn stamp(mesh: &Mesh, paint: &Paint, triangles: &[u32], finest: f32, color: impl Fn(Point) -> Option<u8>) -> Paint {
    let sampler = Sampler::new(paint);
    let mut result = paint.clone();
    for triangle in triangles.iter().map(|triangle| *triangle as usize) {
        let corners = mesh.triangles[triangle].map(|vertex| mesh.vertices[vertex as usize]);
        let longest = (0..3).map(|side| length(subtract(corners[side], corners[(side + 1) % 3]))).fold(0.0, f32::max);
        let depth = (longest / finest.max(1e-3)).log2().ceil().clamp(0.0, f32::from(DEEPEST)) as u8;
        let mut shades = Vec::with_capacity(1 << (2 * depth));
        let mut is_changed = false;
        walk(WHOLE, depth, &mut |part| {
            let shares = centroid(part);
            let point = (0..3).fold([0.0; 3], |sum, corner| add(sum, scale(corners[corner], shares[corner])));
            let before = sampler.color(paint, triangle, shares);
            let after = color(point).unwrap_or(before);
            is_changed |= after != before;
            shades.push(after);
        });
        if is_changed {
            let mut nodes = Vec::new();
            gather(&shades, &mut nodes);
            result.set(triangle, &text(nodes));
        }
    }
    result
}
