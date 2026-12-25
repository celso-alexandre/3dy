type Flat = [f64; 2];

fn side(a: Flat, b: Flat, c: Flat) -> f64 {
    (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
}

pub fn signed_area(points: &[Flat], ring: &[u32]) -> f64 {
    let at = |index: usize| points[ring[index % ring.len()] as usize];
    (0..ring.len()).map(|index| at(index)[0] * at(index + 1)[1] - at(index + 1)[0] * at(index)[1]).sum::<f64>() / 2.0
}

pub fn contains(points: &[Flat], ring: &[u32], point: Flat) -> bool {
    let mut is_inside = false;
    for index in 0..ring.len() {
        let (a, b) = (points[ring[index] as usize], points[ring[(index + 1) % ring.len()] as usize]);
        if (a[1] > point[1]) != (b[1] > point[1]) && point[0] < (b[0] - a[0]) * (point[1] - a[1]) / (b[1] - a[1]) + a[0] {
            is_inside = !is_inside;
        }
    }
    is_inside
}

struct Grid {
    low: Flat,
    cell: f64,
    columns: usize,
    rows: usize,
    cells: Vec<Vec<u32>>,
}

impl Grid {
    fn new(points: &[Flat], members: &[u32], ring: &[u32]) -> Self {
        let place = |member: &u32| points[ring[*member as usize] as usize];
        let (mut low, mut high) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for point in members.iter().map(place) {
            for axis in 0..2 {
                low[axis] = low[axis].min(point[axis]);
                high[axis] = high[axis].max(point[axis]);
            }
        }
        let extent = [0, 1].map(|axis| (high[axis] - low[axis]).max(0.0));
        let cell = ((extent[0] * extent[1]) / members.len().max(1) as f64).sqrt().max(extent[0].max(extent[1]) / 1000.0).max(1e-9);
        let (columns, rows) = ((extent[0] / cell) as usize + 1, (extent[1] / cell) as usize + 1);
        let mut grid = Self { low, cell, columns, rows, cells: vec![Vec::new(); columns * rows] };
        for member in members {
            let at = grid.index(place(member));
            grid.cells[at].push(*member);
        }
        grid
    }

    fn column(&self, value: f64, axis: usize) -> usize {
        let most = if axis == 0 { self.columns } else { self.rows };
        (((value - self.low[axis]) / self.cell).max(0.0) as usize).min(most - 1)
    }

    fn index(&self, point: Flat) -> usize {
        self.column(point[1], 1) * self.columns + self.column(point[0], 0)
    }

    fn any(&self, corners: [Flat; 3], mut check: impl FnMut(u32) -> bool) -> bool {
        let range = |axis: usize| {
            let values = corners.map(|corner| corner[axis]);
            let (least, most) = (values[0].min(values[1]).min(values[2]), values[0].max(values[1]).max(values[2]));
            self.column(least, axis)..=self.column(most, axis)
        };
        range(1).any(|row| range(0).any(|column| self.cells[row * self.columns + column].iter().any(|member| check(*member))))
    }
}

fn clip(points: &[Flat], ring: &[u32], found: &mut Vec<[u32; 3]>) {
    let count = ring.len();
    if count < 3 {
        return;
    }
    let mut next: Vec<usize> = (1..count).chain([0]).collect();
    let mut previous: Vec<usize> = std::iter::once(count - 1).chain(0..count - 1).collect();
    let point = |at: usize| points[ring[at] as usize];
    let bent: Vec<u32> = (0..count).filter(|at| side(point(previous[*at]), point(*at), point(next[*at])) <= 0.0).map(|at| at as u32).collect();
    let grid = Grid::new(points, &bent, ring);
    let mut is_gone = vec![false; count];
    let (mut at, mut left, mut stalled, mut patience) = (0, count, 0, 0);
    while left > 3 {
        let (before, after) = (previous[at], next[at]);
        let [a, b, c] = [before, at, after].map(point);
        let turn = side(a, b, c);
        let is_ear = match patience {
            0 | 1 => {
                turn > 0.0
                    && !grid.any([a, b, c], |other| {
                        let other = other as usize;
                        if is_gone[other] || other == before || other == at || other == after {
                            return false;
                        }
                        let p = point(other);
                        if p == a || p == b || p == c {
                            return false;
                        }
                        side(a, b, p) >= 0.0 && side(b, c, p) >= 0.0 && side(c, a, p) >= 0.0
                    })
            }
            2 => turn >= 0.0,
            _ => true,
        } || turn == 0.0 && a != c && patience > 0;
        if is_ear {
            if a != b && b != c && a != c {
                found.push([ring[before], ring[at], ring[after]]);
            }
            is_gone[at] = true;
            next[before] = after;
            previous[after] = before;
            left -= 1;
            stalled = 0;
            patience = 0;
            at = next[after];
        } else {
            at = after;
            stalled += 1;
            if stalled > left {
                stalled = 0;
                patience += 1;
            }
        }
    }
    found.push([ring[previous[at]], ring[at], ring[next[at]]]);
}

fn joined(points: &[Flat], outer: &[u32], mut holes: Vec<Vec<u32>>) -> Vec<u32> {
    let mut ring = outer.to_vec();
    let rightmost = |hole: &[u32]| {
        (0..hole.len()).max_by(|a, b| points[hole[*a] as usize][0].total_cmp(&points[hole[*b] as usize][0])).unwrap_or(0)
    };
    holes.sort_by(|a, b| points[b[rightmost(b)] as usize][0].total_cmp(&points[a[rightmost(a)] as usize][0]));
    for hole in holes {
        let start = rightmost(&hole);
        let from = points[hole[start] as usize];
        let mut best: Option<(f64, usize)> = None;
        for index in 0..ring.len() {
            let (a, b) = (points[ring[index] as usize], points[ring[(index + 1) % ring.len()] as usize]);
            if (a[1] <= from[1] && b[1] >= from[1]) && a[1] != b[1] {
                let x = a[0] + (from[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
                if x >= from[0] && best.is_none_or(|(known, _)| x < known) {
                    let end = if a[0] > b[0] { index } else { (index + 1) % ring.len() };
                    best = Some((x, end));
                }
            }
        }
        let Some((x, mut end)) = best else { continue };
        let hit = [x, from[1]];
        let corner = points[ring[end] as usize];
        if corner != hit {
            let (a, b, c) = if side(from, hit, corner) > 0.0 { (from, hit, corner) } else { (from, corner, hit) };
            let mut least = f64::INFINITY;
            let count = ring.len();
            let known = end;
            for index in 0..count {
                let p = points[ring[index] as usize];
                if p[0] < from[0] || p == from {
                    continue;
                }
                let is_inside = side(a, b, p) >= 0.0 && side(b, c, p) >= 0.0 && side(c, a, p) >= 0.0;
                let is_reflex = side(points[ring[(index + count - 1) % count] as usize], p, points[ring[(index + 1) % count] as usize]) <= 0.0;
                if is_inside && (is_reflex || index == known) {
                    let slope = (p[1] - from[1]).abs() / (p[0] - from[0]).max(1e-12);
                    if slope < least {
                        (least, end) = (slope, index);
                    }
                }
            }
        }
        let bridge: Vec<u32> = hole[start..].iter().chain(&hole[..=start]).copied().chain([ring[end]]).collect();
        ring.splice(end + 1..end + 1, bridge);
    }
    ring
}

pub fn triangulate(points: &[Flat], rings: &[Vec<u32>]) -> Vec<[u32; 3]> {
    let mut rings: Vec<(Vec<u32>, f64)> = rings
        .iter()
        .map(|ring| {
            let mut ring = ring.clone();
            ring.dedup_by(|a, b| points[*a as usize] == points[*b as usize]);
            while ring.len() > 1 && points[ring[0] as usize] == points[ring[ring.len() - 1] as usize] {
                ring.pop();
            }
            ring
        })
        .filter(|ring| ring.len() >= 3)
        .map(|ring| {
            let area = signed_area(points, &ring);
            (ring, area)
        })
        .filter(|(_, area)| *area != 0.0)
        .collect();
    rings.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    let inside_of = |inner: usize, outer: usize| {
        let ring = &rings[inner].0;
        let votes = ring.iter().step_by(ring.len().div_ceil(5)).filter(|corner| contains(points, &rings[outer].0, points[**corner as usize]));
        votes.count() * 2 > ring.iter().step_by(ring.len().div_ceil(5)).count()
    };
    let holders: Vec<Vec<usize>> = (0..rings.len()).map(|inner| (0..inner).filter(|outer| inside_of(inner, *outer)).collect()).collect();
    let turned = |ring: &(Vec<u32>, f64), is_outer: bool| {
        let mut corners = ring.0.clone();
        if (ring.1 > 0.0) != is_outer {
            corners.reverse();
        }
        corners
    };
    let mut found = Vec::new();
    for outer in (0..rings.len()).filter(|ring| holders[*ring].len().is_multiple_of(2)) {
        let holes = (outer + 1..rings.len())
            .filter(|hole| holders[*hole].len() == holders[outer].len() + 1 && holders[*hole].contains(&outer))
            .map(|hole| turned(&rings[hole], false))
            .collect();
        clip(points, &joined(points, &turned(&rings[outer], true), holes), &mut found);
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn area(points: &[Flat], triangles: &[[u32; 3]]) -> f64 {
        triangles.iter().map(|[a, b, c]| side(points[*a as usize], points[*b as usize], points[*c as usize]) / 2.0).sum()
    }

    fn circle(points: &mut Vec<Flat>, center: Flat, radius: f64, corners: u32) -> Vec<u32> {
        let start = points.len() as u32;
        points.extend((0..corners).map(|corner| {
            let angle = f64::from(corner) / f64::from(corners) * std::f64::consts::TAU;
            let radius = radius * (1.0 + 0.1 * (angle * 7.0).sin());
            [center[0] + radius * angle.cos(), center[1] + radius * angle.sin()]
        }));
        (start..start + corners).collect()
    }

    #[test]
    fn holes_and_islands_are_respected() {
        let mut points = Vec::new();
        let rings = vec![
            circle(&mut points, [0.0, 0.0], 20.0, 400),
            circle(&mut points, [-8.0, 1.0], 5.0, 90),
            circle(&mut points, [8.0, -1.0], 6.0, 120),
            circle(&mut points, [8.0, -1.0], 2.0, 30),
            circle(&mut points, [50.0, 0.0], 3.0, 40),
        ];
        let sizes: Vec<f64> = rings.iter().map(|ring| signed_area(&points, ring)).collect();
        let wanted = sizes[0] - sizes[1] - sizes[2] + sizes[3] + sizes[4];
        let triangles = triangulate(&points, &rings);
        assert!((area(&points, &triangles) - wanted).abs() < wanted * 1e-9, "{} {wanted}", area(&points, &triangles));
        let total: f64 = triangles.iter().map(|triangle| area(&points, &[*triangle]).abs()).sum();
        assert!((total - wanted).abs() < wanted * 1e-9);
        assert_eq!(triangles.len(), 400 + 90 + 120 - 2 + 2 * 2 + 28 + 38);
    }

    #[test]
    fn crossing_and_flat_rings_end_without_panicking() {
        let points = [[0.0, 0.0], [4.0, 4.0], [4.0, 0.0], [0.0, 4.0], [1.0, 0.0], [2.0, 0.0], [3.0, 0.0], [f64::NAN, 1.0]];
        for ring in [vec![0, 1, 2, 3], vec![0, 4, 5, 6], vec![0, 0, 0, 1], vec![0, 7, 2, 3], vec![0, 4, 5, 6, 2, 1]] {
            assert!(triangulate(&points, &[ring]).len() <= 6);
        }
    }
}
