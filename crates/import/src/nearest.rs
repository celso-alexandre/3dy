use crate::vector::{Point, area_vector, dot, subtract, unit};

const LEAF: usize = 6;
const MOST_LOOKS: usize = 12_000;

struct Node {
    low: [f32; 3],
    high: [f32; 3],
    start: u32,
    count: u32,
    right: u32,
}

pub struct Nearest {
    nodes: Vec<Node>,
    order: Vec<u32>,
    corners: Vec<[[f32; 3]; 3]>,
    normals: Vec<[f32; 3]>,
}

#[derive(Clone, Copy, Debug)]
pub struct Found {
    pub triangle: usize,
    pub shares: [f32; 3],
}

fn wide(point: [f32; 3]) -> Point {
    point.map(f64::from)
}

fn closest(point: Point, [a, b, c]: [Point; 3]) -> [f64; 3] {
    let (ab, ac, ap) = (subtract(b, a), subtract(c, a), subtract(point, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    if d1 <= 0.0 && d2 <= 0.0 {
        return [1.0, 0.0, 0.0];
    }
    let bp = subtract(point, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return [0.0, 1.0, 0.0];
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let along = d1 / (d1 - d3).max(1e-300);
        return [1.0 - along, along, 0.0];
    }
    let cp = subtract(point, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return [0.0, 0.0, 1.0];
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let along = d2 / (d2 - d6).max(1e-300);
        return [1.0 - along, 0.0, along];
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && d4 - d3 >= 0.0 && d5 - d6 >= 0.0 {
        let along = (d4 - d3) / ((d4 - d3) + (d5 - d6)).max(1e-300);
        return [0.0, 1.0 - along, along];
    }
    let total = va + vb + vc;
    if total <= 0.0 { [1.0, 0.0, 0.0] } else { [va / total, vb / total, vc / total] }
}

impl Nearest {
    pub fn new(triangles: impl Iterator<Item = ([Point; 3], bool)>) -> Self {
        let (corners, normals): (Vec<[[f32; 3]; 3]>, Vec<[f32; 3]>) = triangles
            .map(|(corners, is_mirrored)| {
                let normal = unit(area_vector(corners)).unwrap_or_default().map(|value| if is_mirrored { -value } else { value } as f32);
                (corners.map(|corner| corner.map(|value| value as f32)), normal)
            })
            .unzip();
        let is_sound = |index: &u32| corners[*index as usize].iter().flatten().all(|value| value.is_finite());
        let order: Vec<u32> = (0..corners.len() as u32).filter(is_sound).collect();
        let mut tree = Self { nodes: Vec::new(), order, corners, normals };
        if !tree.order.is_empty() {
            let middles: Vec<[f32; 3]> = tree.corners.iter().map(|[a, b, c]| std::array::from_fn(|axis| (a[axis] + b[axis] + c[axis]) / 3.0)).collect();
            tree.split(0, tree.order.len(), &middles);
        }
        tree
    }

    fn split(&mut self, start: usize, end: usize, middles: &[[f32; 3]]) -> u32 {
        let (mut low, mut high) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
        for corner in self.order[start..end].iter().flat_map(|index| &self.corners[*index as usize]) {
            for axis in 0..3 {
                (low[axis], high[axis]) = (low[axis].min(corner[axis]), high[axis].max(corner[axis]));
            }
        }
        let node = self.nodes.len();
        self.nodes.push(Node { low, high, start: start as u32, count: (end - start) as u32, right: 0 });
        if end - start > LEAF {
            let axis = (0..3).max_by(|a, b| (high[*a] - low[*a]).total_cmp(&(high[*b] - low[*b]))).unwrap_or(0);
            let middle = (end - start) / 2;
            self.order[start..end].select_nth_unstable_by(middle, |a, b| middles[*a as usize][axis].total_cmp(&middles[*b as usize][axis]));
            self.split(start, start + middle, middles);
            let right = self.split(start + middle, end, middles);
            self.nodes[node].count = 0;
            self.nodes[node].right = right;
        }
        node as u32
    }

    pub fn find(&self, point: Point, normal: Option<Point>, far: f64) -> Option<Found> {
        const FACING: f64 = 0.25;
        if self.nodes.is_empty() || !point.iter().all(|value| value.is_finite()) {
            return None;
        }
        let gap = |node: &Node| (0..3).map(|axis| (f64::from(node.low[axis]) - point[axis]).max(point[axis] - f64::from(node.high[axis])).max(0.0).powi(2)).sum::<f64>();
        let mut best = far * far;
        let mut found = None;
        let mut looks = 0;
        let mut waiting = vec![0_usize];
        while let Some(index) = waiting.pop() {
            let node = &self.nodes[index];
            if gap(node) > best {
                continue;
            }
            if node.count == 0 {
                let (left, right) = (index + 1, node.right as usize);
                let is_left_near = gap(&self.nodes[left]) <= gap(&self.nodes[right]);
                waiting.extend(if is_left_near { [right, left] } else { [left, right] });
                continue;
            }
            looks += node.count as usize;
            if looks > MOST_LOOKS {
                break;
            }
            for triangle in &self.order[node.start as usize..(node.start + node.count) as usize] {
                let own = *triangle as usize;
                if normal.is_some_and(|normal| dot(normal, wide(self.normals[own])) < FACING) {
                    continue;
                }
                let corners = self.corners[own].map(wide);
                let shares = closest(point, corners);
                let at: Point = std::array::from_fn(|axis| (0..3).map(|corner| shares[corner] * corners[corner][axis]).sum());
                let away = subtract(point, at);
                let away = dot(away, away);
                if away < best || found.is_none() && away <= best {
                    best = away;
                    found = Some(Found { triangle: own, shares: shares.map(|share| share as f32) });
                }
            }
        }
        found
    }

    pub fn corners(&self, triangle: usize) -> [Point; 3] {
        self.corners[triangle].map(wide)
    }

    pub fn normal(&self, triangle: usize) -> Point {
        wide(self.normals[triangle])
    }
}

pub fn parallel_few<Value: Send>(count: usize, make: impl Fn(usize) -> Value + Sync) -> Vec<Value> {
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(6));
    let size = count.div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let running: Vec<_> = (0..count).step_by(size).map(|start| (start, &make)).map(|(start, make)| scope.spawn(move || (start..(start + size).min(count)).map(make).collect::<Vec<_>>())).collect();
        running.into_iter().flat_map(|one| one.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

pub fn parallel<Value: Send>(count: usize, make: impl Fn(usize) -> Value + Sync) -> Vec<Value> {
    const MOST_THREADS: usize = 6;
    let threads = std::thread::available_parallelism().map_or(1, |threads| threads.get().min(MOST_THREADS));
    let size = count.div_ceil(threads).max(512);
    let chunks: Vec<std::ops::Range<usize>> = (0..count.div_ceil(size)).map(|chunk| chunk * size..((chunk + 1) * size).min(count)).collect();
    std::thread::scope(|scope| {
        let running: Vec<_> = chunks.into_iter().map(|range| scope.spawn(|| range.map(&make).collect::<Vec<_>>())).collect();
        running.into_iter().flat_map(|one| one.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic))).collect()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vector::length;

    #[test]
    fn the_nearest_triangle_is_the_one_found_by_looking_at_all() {
        let mut seed = 11_u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 40) as f64 / 16_777_216.0 * 50.0
        };
        let triangles: Vec<[Point; 3]> = (0..700)
            .map(|_| {
                let at = [next(), next(), next()];
                [at, [at[0] + next() / 10.0, at[1], at[2]], [at[0], at[1] + next() / 10.0, at[2] + next() / 20.0]]
            })
            .collect();
        let tree = Nearest::new(triangles.iter().map(|corners| (*corners, false)));
        for _ in 0..400 {
            let point = [next(), next(), next()];
            let away = |corners: &[Point; 3]| {
                let shares = closest(point, *corners);
                length(subtract(point, std::array::from_fn(|axis| (0..3).map(|corner| shares[corner] * corners[corner][axis]).sum())))
            };
            let wanted = triangles.iter().map(away).fold(f64::INFINITY, f64::min);
            let found = tree.find(point, None, 1e9).expect("one").triangle;
            assert!((away(&triangles[found]) - wanted).abs() < 1e-3);
        }
        assert!(Nearest::new(std::iter::empty()).find([0.0; 3], None, 9.0).is_none());
        assert!(Nearest::new([([[f64::NAN; 3]; 3], false)].into_iter()).find([0.0; 3], None, 9.0).is_none());
    }
}
