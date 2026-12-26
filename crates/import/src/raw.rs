use crate::vector::Point;

pub type Rgb = [u8; 3];

pub const MOST_TRIANGLES: usize = 6_000_000;
pub const FARTHEST: f64 = 1e9;

#[derive(Clone, Debug, Default)]
pub struct Picture {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Rgb>,
}

impl Picture {
    pub fn at(&self, [u, v]: [f32; 2]) -> Rgb {
        let place = |share: f32, size: usize| {
            let share = if share.is_finite() { share - share.floor() } else { 0.0 };
            ((share * size as f32) as usize).min(size.saturating_sub(1))
        };
        let (x, y) = (place(u, self.width), place(1.0 - v, self.height));
        self.pixels.get(y * self.width + x).copied().unwrap_or([255; 3])
    }

    pub fn is_edge(&self, [u, v]: [f32; 2]) -> bool {
        const AWAY: f32 = 2.0;
        const DIFFERENT: u32 = 36;
        let (across, along) = (AWAY / self.width.max(1) as f32, AWAY / self.height.max(1) as f32);
        let own = self.at([u, v]);
        let near = [[u - across, v], [u + across, v], [u, v - along], [u, v + along]];
        near.iter().any(|place| self.at(*place).iter().zip(own).map(|(near, own)| u32::from(near.abs_diff(own))).sum::<u32>() > DIFFERENT)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Textured {
    pub picture: Option<u16>,
    pub places: [[f32; 2]; 3],
}

#[derive(Clone, Debug, Default)]
pub struct Raw {
    pub name: String,
    pub points: Vec<Point>,
    pub triangles: Vec<[u32; 3]>,
    pub colors: Vec<[Rgb; 3]>,
    pub textured: Vec<Textured>,
    pub pictures: Vec<Picture>,
    pub picture_names: Vec<String>,
    pub origin: Option<std::sync::Arc<Origin>>,
}

pub struct Origin {
    pub nearest: crate::nearest::Nearest,
    pub seen: Vec<usize>,
    pub raw: Raw,
    pub far: f64,
}

impl std::fmt::Debug for Origin {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "Origin({})", self.seen.len())
    }
}

impl Origin {
    fn color(&self, point: Point, normal: Option<Point>) -> Option<Rgb> {
        let hit = self.nearest.find(point, normal, self.far).or_else(|| self.nearest.find(point, None, self.far))?;
        Some(self.raw.color(self.seen[hit.triangle], hit.shares))
    }
}

impl Raw {
    pub fn corners(&self, triangle: usize) -> [Point; 3] {
        self.triangles[triangle].map(|point| self.points[point as usize])
    }

    pub fn has_colors(&self) -> bool {
        !self.colors.is_empty()
    }

    pub fn bounds(&self) -> Option<[Point; 2]> {
        let used = self.triangles.iter().flatten().map(|point| self.points[*point as usize]);
        used.fold(None, |bounds: Option<[Point; 2]>, point| {
            let [low, high] = bounds.unwrap_or([point; 2]);
            Some([std::array::from_fn(|axis| low[axis].min(point[axis])), std::array::from_fn(|axis| high[axis].max(point[axis]))])
        })
    }

    pub fn volume(&self) -> f64 {
        let Some([low, high]) = self.bounds() else { return 0.0 };
        let middle: Point = std::array::from_fn(|axis| (low[axis] + high[axis]) / 2.0);
        (0..self.triangles.len())
            .map(|triangle| {
                let [a, b, c] = self.corners(triangle).map(|point| crate::vector::subtract(point, middle));
                crate::vector::dot(a, crate::vector::cross(b, c)) / 6.0
            })
            .sum()
    }

    pub fn keep(&mut self, mut is_kept: impl FnMut(usize) -> bool) -> usize {
        let before = self.triangles.len();
        let mut kept = 0;
        for index in 0..before {
            if is_kept(index) {
                self.triangles[kept] = self.triangles[index];
                if !self.colors.is_empty() {
                    self.colors[kept] = self.colors[index];
                }
                if !self.textured.is_empty() {
                    self.textured[kept] = self.textured[index];
                }
                kept += 1;
            }
        }
        self.triangles.truncate(kept);
        self.colors.truncate(kept);
        self.textured.truncate(kept);
        before - kept
    }

    pub fn flip(&mut self, triangle: usize) {
        self.triangles[triangle].swap(1, 2);
        if let Some(colors) = self.colors.get_mut(triangle) {
            colors.swap(1, 2);
        }
        if let Some(textured) = self.textured.get_mut(triangle) {
            textured.places.swap(1, 2);
        }
    }

    fn in_picture(&self, triangle: usize, shares: [f32; 3]) -> Option<(&Picture, [f32; 2])> {
        let textured = self.textured.get(triangle)?;
        let place = std::array::from_fn(|axis| (0..3).map(|corner| textured.places[corner][axis] * shares[corner]).sum());
        Some((&self.pictures[usize::from(textured.picture?)], place))
    }

    pub fn is_edge(&self, triangle: usize, shares: [f32; 3]) -> bool {
        self.in_picture(triangle, shares).is_some_and(|(picture, place)| picture.is_edge(place))
    }

    pub fn color(&self, triangle: usize, shares: [f32; 3]) -> Rgb {
        if let Some(origin) = &self.origin {
            let corners = self.corners(triangle);
            let point = std::array::from_fn(|axis| (0..3).map(|corner| corners[corner][axis] * f64::from(shares[corner])).sum());
            if let Some(color) = origin.color(point, crate::vector::unit(crate::vector::area_vector(corners))) {
                return color;
            }
        }
        if let Some((picture, place)) = self.in_picture(triangle, shares) {
            return picture.at(place);
        }
        let nearest = (0..3).fold(0, |best, corner| if shares[corner] > shares[best] { corner } else { best });
        self.colors.get(triangle).map_or([255; 3], |colors| colors[nearest])
    }
}
