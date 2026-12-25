#[derive(Default)]
pub struct Regions {
    pub slots: Vec<u32>,
    offsets: Vec<u32>,
    neighbors: Vec<u32>,
}

const NONE: u32 = u32::MAX;

fn find(parents: &mut [u32], mut at: u32) -> u32 {
    while parents[at as usize] != at {
        parents[at as usize] = parents[parents[at as usize] as usize];
        at = parents[at as usize];
    }
    at
}

pub fn weld(positions: &[[f32; 3]]) -> Vec<u32> {
    let size = (positions.len() * 2).next_power_of_two().max(8);
    let mut table = vec![NONE; size];
    let mut same = Vec::with_capacity(positions.len());
    for (index, position) in positions.iter().enumerate() {
        let bits = position.map(|v| (v + 0.0).to_bits() as u64);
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

impl Regions {
    pub fn build(vertices: usize, indices: &[u32], slots: &[u8], middles: &[(u32, u32, u32)]) -> (Self, Vec<u32>) {
        let mut halves = vec![(NONE, NONE); if middles.is_empty() { 0 } else { vertices }];
        for (middle, a, b) in middles {
            halves[*middle as usize] = (*a, *b);
        }
        let whole = |a: u32, b: u32| {
            let inside = |middle: u32, end: u32| {
                halves.get(middle as usize).copied().filter(|(p, q)| *p != NONE && (*p == end || *q == end) && middle != end)
            };
            inside(a, b).or_else(|| inside(b, a))
        };
        let each_edge = |triangle: &[u32], visit: &mut dyn FnMut(u32, u32)| {
            for (a, b) in [(triangle[0], triangle[1]), (triangle[1], triangle[2]), (triangle[2], triangle[0])] {
                let mut edge = (a, b);
                visit(a.min(b), a.max(b));
                for _ in 0..24 {
                    let Some(next) = whole(edge.0, edge.1) else { break };
                    edge = next;
                    visit(edge.0.min(edge.1), edge.0.max(edge.1));
                }
            }
        };
        let mut starts = vec![0u32; vertices + 1];
        for triangle in indices.chunks_exact(3) {
            each_edge(triangle, &mut |low, _| starts[low as usize + 1] += 1);
        }
        for i in 1..starts.len() {
            starts[i] += starts[i - 1];
        }
        let mut entries = vec![(0u32, 0u32); starts[vertices] as usize];
        let mut next = starts.clone();
        for (index, triangle) in indices.chunks_exact(3).enumerate() {
            each_edge(triangle, &mut |low, high| {
                entries[next[low as usize] as usize] = (high, index as u32);
                next[low as usize] += 1;
            });
        }
        drop(next);
        let mut parents: Vec<u32> = (0..slots.len() as u32).collect();
        let mut borders = Vec::new();
        for vertex in 0..vertices {
            let bucket = &mut entries[starts[vertex] as usize..starts[vertex + 1] as usize];
            bucket.sort_unstable();
            for edge in bucket.chunk_by(|a, b| a.0 == b.0) {
                for (i, (_, a)) in edge.iter().enumerate() {
                    for (_, b) in &edge[i + 1..] {
                        if slots[*a as usize] == slots[*b as usize] {
                            let (a, b) = (find(&mut parents, *a), find(&mut parents, *b));
                            parents[a.max(b) as usize] = a.min(b);
                        } else {
                            borders.push((*a, *b));
                        }
                    }
                }
            }
        }
        drop(entries);
        let mut regions = Regions::default();
        let mut ids = vec![0u32; slots.len()];
        for triangle in 0..slots.len() {
            let root = find(&mut parents, triangle as u32) as usize;
            if root == triangle {
                ids[triangle] = regions.slots.len() as u32;
                regions.slots.push(slots[triangle] as u32);
            } else {
                ids[triangle] = ids[root];
            }
        }
        let mut pairs: Vec<(u32, u32)> =
            borders.iter().map(|(a, b)| (ids[*a as usize], ids[*b as usize])).flat_map(|(a, b)| [(a, b), (b, a)]).collect();
        pairs.sort_unstable();
        pairs.dedup();
        regions.offsets = vec![0; regions.slots.len() + 1];
        for (a, _) in &pairs {
            regions.offsets[*a as usize + 1] += 1;
        }
        for i in 1..regions.offsets.len() {
            regions.offsets[i] += regions.offsets[i - 1];
        }
        regions.neighbors = pairs.into_iter().map(|(_, b)| b).collect();
        (regions, ids)
    }

    pub fn beside(&self, region: u32) -> &[u32] {
        &self.neighbors[self.offsets[region as usize] as usize..self.offsets[region as usize + 1] as usize]
    }

    pub fn connected(&self, paint: &[u32], from: u32) -> Vec<u32> {
        let mut seen = vec![false; paint.len()];
        seen[from as usize] = true;
        let mut found = vec![from];
        let mut at = 0;
        while at < found.len() {
            let region = found[at] as usize;
            for other in &self.neighbors[self.offsets[region] as usize..self.offsets[region + 1] as usize] {
                if !seen[*other as usize] && paint[*other as usize] == paint[from as usize] {
                    seen[*other as usize] = true;
                    found.push(*other);
                }
            }
            at += 1;
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strip(slots: &[u8]) -> (Regions, Vec<u32>) {
        let indices: Vec<u32> = (0..slots.len() as u32).flat_map(|i| [i, i + 1, i + 2]).collect();
        Regions::build(slots.len() + 2, &indices, slots, &[])
    }

    #[test]
    fn a_region_ends_where_the_color_changes() {
        let (regions, ids) = strip(&[1, 1, 2, 2, 1]);
        assert_eq!(ids, [0, 0, 1, 1, 2]);
        assert_eq!(regions.slots, [1, 2, 1]);
        assert_eq!(regions.connected(&[1, 2, 1], 0), [0]);
    }

    #[test]
    fn painted_neighbors_become_one_region() {
        let (regions, _) = strip(&[1, 1, 2, 2, 1, 3]);
        let mut found = regions.connected(&[1, 1, 1, 3], 2);
        found.sort_unstable();
        assert_eq!(found, [0, 1, 2]);
    }

    #[test]
    fn touching_only_at_a_corner_is_not_connected() {
        let (_, ids) = Regions::build(5, &[0, 1, 2, 2, 3, 4], &[1, 1], &[]);
        assert_eq!(ids, [0, 1]);
    }

    #[test]
    fn a_split_triangle_stays_joined_to_its_whole_neighbor() {
        let (_, ids) = Regions::build(5, &[0, 4, 2, 4, 1, 2, 1, 0, 3], &[1, 2, 2], &[(4, 0, 1)]);
        assert_eq!(ids, [0, 1, 1]);
    }

    #[test]
    fn repeated_vertices_are_welded() {
        assert_eq!(weld(&[[0.0; 3], [1.0, 0.0, 0.0], [0.0, -0.0, 0.0], [1.0, 0.0, 0.0]]), [0, 1, 0, 1]);
    }
}
