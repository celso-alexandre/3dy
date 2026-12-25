use glam::{DMat4, DVec2, DVec3, DVec4};

const MAX_PITCH: f64 = std::f64::consts::FRAC_PI_2;
const MIN_DISTANCE: f64 = 2.0;

#[derive(Clone, Copy, Debug)]
pub struct Bounds {
    pub min: DVec3,
    pub max: DVec3,
}

impl Bounds {
    pub fn center(&self) -> DVec3 {
        (self.min + self.max) * 0.5
    }
    pub fn diagonal(&self) -> f64 {
        (self.max - self.min).length()
    }
    pub fn union(self, other: Bounds) -> Bounds {
        Bounds { min: self.min.min(other.min), max: self.max.max(other.max) }
    }
    pub fn corners(&self) -> [DVec3; 8] {
        std::array::from_fn(|i| {
            DVec3::new(
                if i & 1 == 0 { self.min.x } else { self.max.x },
                if i & 2 == 0 { self.min.y } else { self.max.y },
                if i & 4 == 0 { self.min.z } else { self.max.z },
            )
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Camera {
    pub eye: DVec3,
    pub yaw: f64,
    pub pitch: f64,
    pub focus_depth: f64,
    pub vertical_fov: f64,
    pub viewport: DVec2,
    pub limits: Bounds,
}

impl Camera {
    pub fn new(limits: Bounds, viewport: DVec2) -> Self {
        let mut camera = Camera {
            eye: DVec3::ZERO,
            yaw: 60f64.to_radians(),
            pitch: 32f64.to_radians(),
            focus_depth: 100.0,
            vertical_fov: 35f64.to_radians(),
            viewport,
            limits,
        };
        camera.frame(limits);
        camera
    }

    pub fn forward(&self) -> DVec3 {
        let (sin_yaw, cos_yaw) = self.yaw.sin_cos();
        let (sin_pitch, cos_pitch) = self.pitch.sin_cos();
        DVec3::new(cos_pitch * cos_yaw, cos_pitch * sin_yaw, -sin_pitch)
    }
    pub fn right(&self) -> DVec3 {
        DVec3::new(self.yaw.sin(), -self.yaw.cos(), 0.0)
    }
    pub fn up(&self) -> DVec3 {
        self.right().cross(self.forward())
    }
    fn tan_half(&self) -> f64 {
        (self.vertical_fov * 0.5).tan()
    }
    fn max_distance(&self) -> f64 {
        self.limits.diagonal() * 6.0
    }

    pub fn depth_of(&self, point: DVec3) -> f64 {
        (point - self.eye).dot(self.forward())
    }

    pub fn units_per_pixel(&self, depth: f64) -> f64 {
        2.0 * depth * self.tan_half() / self.viewport.y
    }

    pub fn project(&self, point: DVec3) -> Option<DVec2> {
        let depth = self.depth_of(point);
        if depth <= 1e-6 {
            return None;
        }
        let scale = self.units_per_pixel(depth);
        let delta = point - self.eye;
        Some(self.viewport * 0.5 + DVec2::new(delta.dot(self.right()), -delta.dot(self.up())) / scale)
    }

    pub fn ray(&self, pixel: DVec2) -> DVec3 {
        let offset = (pixel - self.viewport * 0.5) * self.units_per_pixel(1.0);
        self.forward() + self.right() * offset.x - self.up() * offset.y
    }

    pub fn point_at(&self, pixel: DVec2, depth: f64) -> DVec3 {
        self.eye + self.ray(pixel) * depth
    }

    pub fn bed_point(&self, pixel: DVec2) -> Option<DVec3> {
        let ray = self.ray(pixel);
        if ray.z.abs() < 0.02 {
            return None;
        }
        let depth = -self.eye.z / ray.z;
        let point = self.eye + ray * depth;
        let margin = self.limits.diagonal() * 0.25;
        let inside = point.x >= self.limits.min.x - margin
            && point.x <= self.limits.max.x + margin
            && point.y >= self.limits.min.y - margin
            && point.y <= self.limits.max.y + margin;
        (depth > MIN_DISTANCE && inside).then_some(point)
    }

    pub fn fallback_anchor(&self, pixel: DVec2) -> DVec3 {
        self.bed_point(pixel).unwrap_or_else(|| self.point_at(pixel, self.focus_depth))
    }

    fn set_focus(&mut self, anchor: DVec3) {
        self.focus_depth = self.depth_of(anchor).clamp(MIN_DISTANCE, self.max_distance());
    }

    fn middle(&self) -> DVec3 {
        self.eye + self.forward() * self.focus_depth
    }

    fn keep_in_scene(&mut self, before: DVec3) {
        let middle = self.middle();
        self.eye += middle.clamp(self.limits.min.min(before), self.limits.max.max(before)) - middle;
    }

    pub fn sees_scene(&self) -> bool {
        (0..=12).flat_map(|x| (0..=12).map(move |y| DVec2::new(x as f64, y as f64) / 12.0)).any(|at| {
            let ray = self.ray(at * self.viewport).recip();
            let (a, b) = ((self.limits.min - self.eye) * ray, (self.limits.max - self.eye) * ray);
            a.max(b).min_element() >= a.min(b).max_element().max(0.0)
        })
    }

    fn step(&mut self, change: impl FnOnce(&mut Camera)) {
        let saved = *self;
        change(self);
        if !self.sees_scene() && saved.sees_scene() {
            *self = saved;
        }
    }

    pub fn pan(&mut self, anchor: DVec3, pixels: DVec2) {
        self.step(|camera| camera.pan_step(anchor, pixels));
    }

    pub fn zoom(&mut self, anchor: DVec3, factor: f64) {
        if factor.is_finite() && factor > 0.0 {
            self.step(|camera| camera.zoom_step(anchor, factor));
        }
    }

    pub fn orbit(&mut self, pivot: DVec3, radians: DVec2) {
        self.step(|camera| camera.orbit_step(pivot, radians));
    }

    fn pan_step(&mut self, anchor: DVec3, pixels: DVec2) {
        self.set_focus(anchor);
        let before = self.middle();
        let scale = self.units_per_pixel(self.focus_depth);
        self.eye += (self.up() * pixels.y - self.right() * pixels.x) * scale;
        self.keep_in_scene(before);
    }

    fn zoom_step(&mut self, anchor: DVec3, factor: f64) {
        self.set_focus(anchor);
        let before = self.middle();
        let target = (self.focus_depth / factor).clamp(MIN_DISTANCE, self.max_distance());
        self.eye = anchor + (self.eye - anchor) * (target / self.focus_depth);
        self.focus_depth = target;
        self.keep_in_scene(before);
    }

    fn orbit_step(&mut self, pivot: DVec3, radians: DVec2) {
        self.set_focus(pivot);
        let before = self.middle();
        let offset = self.eye - pivot;
        let local = DVec3::new(offset.dot(self.right()), offset.dot(self.up()), offset.dot(self.forward()));
        self.yaw = (self.yaw - radians.x).rem_euclid(std::f64::consts::TAU);
        self.pitch = (self.pitch + radians.y).clamp(-MAX_PITCH, MAX_PITCH);
        self.eye = pivot + self.right() * local.x + self.up() * local.y + self.forward() * local.z;
        self.keep_in_scene(before);
    }

    pub fn radians_per_pixel(&self) -> f64 {
        1.5 * std::f64::consts::PI / self.viewport.y.max(200.0)
    }

    pub fn frame(&mut self, target: Bounds) {
        let center = target.center();
        let (tan_y, tan_x) = (self.tan_half(), self.tan_half() * self.viewport.x / self.viewport.y);
        let mut distance = MIN_DISTANCE;
        for corner in target.corners() {
            let delta = corner - center;
            let depth = delta.dot(self.forward());
            distance = distance
                .max(delta.dot(self.right()).abs() / tan_x - depth)
                .max(delta.dot(self.up()).abs() / tan_y - depth);
        }
        self.focus_depth = (distance * 1.08).clamp(MIN_DISTANCE, self.max_distance());
        self.eye = center - self.forward() * self.focus_depth;
    }

    pub fn frame_points(&mut self, points: &[DVec3], margin: f64) {
        let first = Bounds { min: DVec3::INFINITY, max: DVec3::NEG_INFINITY };
        let around = points.iter().fold(first, |b, p| Bounds { min: b.min.min(*p), max: b.max.max(*p) });
        if !around.min.is_finite() {
            return self.frame(self.limits);
        }
        self.frame(around);
        for _ in 0..24 {
            let seen: Vec<DVec2> = points.iter().filter_map(|p| self.project(*p)).collect();
            let low = seen.iter().copied().fold(DVec2::INFINITY, DVec2::min);
            let high = seen.iter().copied().fold(DVec2::NEG_INFINITY, DVec2::max);
            let shift = ((low + high) * 0.5 - self.viewport * 0.5) * self.units_per_pixel(self.focus_depth);
            self.eye += self.right() * shift.x - self.up() * shift.y;
            let fill = ((high - low) / (self.viewport * (1.0 - margin))).max_element();
            let distance = (self.focus_depth * fill).clamp(MIN_DISTANCE, self.max_distance());
            self.eye += self.forward() * (self.focus_depth - distance);
            self.focus_depth = distance;
        }
    }

    pub fn look(&mut self, yaw_degrees: f64, pitch_degrees: f64, target: Bounds) {
        self.yaw = yaw_degrees.to_radians();
        self.pitch = pitch_degrees.to_radians().clamp(-MAX_PITCH, MAX_PITCH);
        self.frame(target);
    }

    pub fn view_projection(&self) -> DMat4 {
        let (right, up, forward) = (self.right(), self.up(), self.forward());
        let radius = self.limits.diagonal() * 0.5;
        let center_depth = self.depth_of(self.limits.center());
        let near = (center_depth - radius * 1.5).max(0.25);
        let far = (center_depth + radius * 1.5).max(near + 10.0);
        let y = 1.0 / self.tan_half();
        let x = y * self.viewport.y / self.viewport.x;
        let k = far / (far - near);
        let row = |axis: DVec3| DVec4::new(axis.x, axis.y, axis.z, -axis.dot(self.eye));
        let depth = row(forward);
        DMat4::from_cols(row(right) * x, row(up) * y, depth * k - DVec4::new(0.0, 0.0, 0.0, near * k), depth).transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Random(u64);
    impl Random {
        fn next(&mut self) -> f64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 11) as f64 / (1u64 << 53) as f64
        }
        fn range(&mut self, low: f64, high: f64) -> f64 {
            low + (high - low) * self.next()
        }
    }

    fn plate() -> Bounds {
        Bounds { min: DVec3::ZERO, max: DVec3::new(180.0, 180.0, 90.0) }
    }
    fn camera() -> Camera {
        Camera::new(plate(), DVec2::new(1200.0, 800.0))
    }
    fn close(a: DVec2, b: DVec2) {
        assert!((a - b).length() < 1e-6, "{a} != {b}");
    }

    #[test]
    fn a_small_gesture_never_jumps() {
        let mut random = Random(0xD1B5_4A32_D192_ED03);
        for _ in 0..200 {
            let mut camera = camera();
            for _ in 0..200 {
                let pixel = DVec2::new(random.range(0.0, 1200.0), random.range(0.0, 800.0));
                let anchor = camera.fallback_anchor(pixel);
                let mut small = camera;
                let depth = camera.depth_of(anchor).max(camera.focus_depth);
                match (random.next() * 3.0) as u8 {
                    0 => small.pan(anchor, DVec2::new(0.6, 0.8)),
                    1 => small.zoom(anchor, 1.001),
                    _ => small.orbit(anchor, DVec2::new(0.001, 0.001)),
                }
                assert!((small.eye - camera.eye).length() < depth * 0.006 + 0.01, "{camera:?} {anchor}");
                camera.pan(anchor, DVec2::new(random.range(-300.0, 300.0), random.range(-300.0, 300.0)));
                camera.zoom(anchor, random.range(0.5, 2.0));
                camera.orbit(anchor, DVec2::new(random.range(-1.0, 1.0), random.range(-1.0, 1.0)));
            }
        }
    }

    #[test]
    fn project_inverts_point_at() {
        let camera = camera();
        let pixel = DVec2::new(333.0, 611.0);
        close(camera.project(camera.point_at(pixel, 170.0)).unwrap(), pixel);
    }

    #[test]
    fn matrix_agrees_with_project() {
        let camera = camera();
        let point = DVec3::new(40.0, 120.0, 30.0);
        let clip = camera.view_projection() * point.extend(1.0);
        let ndc = clip / clip.w;
        assert!(ndc.z > 0.0 && ndc.z < 1.0);
        close(DVec2::new((ndc.x + 1.0) * 600.0, (1.0 - ndc.y) * 400.0), camera.project(point).unwrap());
    }

    #[test]
    fn pan_keeps_grabbed_point_under_cursor_at_any_depth() {
        for anchor in [DVec3::new(90.0, 90.0, 0.0), DVec3::new(60.0, 70.0, 80.0)] {
            let mut camera = camera();
            let start = camera.project(anchor).unwrap();
            for step in [DVec2::new(30.0, -12.0), DVec2::new(-55.0, 20.0)] {
                camera.pan(anchor, step);
            }
            close(camera.project(anchor).unwrap(), start + DVec2::new(-25.0, 8.0));
        }
    }

    #[test]
    fn zoom_keeps_point_under_cursor_and_halves_distance() {
        let mut camera = camera();
        let anchor = DVec3::new(120.0, 60.0, 25.0);
        let (pixel, depth) = (camera.project(anchor).unwrap(), camera.depth_of(anchor));
        camera.zoom(anchor, 2.0);
        close(camera.project(anchor).unwrap(), pixel);
        assert!((camera.depth_of(anchor) - depth / 2.0).abs() < 1e-9);
    }

    #[test]
    fn zoom_never_passes_through_the_surface() {
        let mut camera = camera();
        let anchor = DVec3::new(90.0, 90.0, 40.0);
        for _ in 0..500 {
            camera.zoom(anchor, 1.5);
        }
        assert!(camera.depth_of(anchor) >= MIN_DISTANCE - 1e-9);
        for _ in 0..500 {
            camera.zoom(anchor, 0.5);
        }
        assert!(camera.focus_depth <= camera.max_distance() + 1e-6);
        assert!(camera.project(plate().center()).is_some());
    }

    #[test]
    fn orbit_keeps_pivot_pixel() {
        let mut camera = camera();
        let pivot = DVec3::new(100.0, 80.0, 35.0);
        let pixel = camera.project(pivot).unwrap();
        camera.orbit(pivot, DVec2::new(0.7, 0.3));
        close(camera.project(pivot).unwrap(), pixel);
        camera.orbit(pivot, DVec2::new(-2.0, -0.5));
        close(camera.project(pivot).unwrap(), pixel);
    }

    #[test]
    fn orbit_cannot_flip() {
        let mut camera = camera();
        let pivot = plate().center();
        for _ in 0..50 {
            camera.orbit(pivot, DVec2::new(0.1, 1.0));
            assert!(camera.up().z >= -1e-9 && camera.right().z == 0.0);
        }
        assert!((camera.forward().z + 1.0).abs() < 1e-9);
        for _ in 0..50 {
            camera.orbit(pivot, DVec2::new(0.1, -1.0));
            assert!(camera.up().z >= -1e-9);
        }
        assert!((camera.forward().z - 1.0).abs() < 1e-9);
    }

    #[test]
    fn dragging_right_turns_the_front_to_the_right() {
        let mut camera = camera();
        let pivot = plate().center();
        let front = pivot - camera.forward() * 40.0;
        let before = camera.project(front).unwrap();
        camera.orbit(pivot, DVec2::new(0.05, 0.05));
        let after = camera.project(front).unwrap();
        assert!(after.x > before.x && after.y > before.y);
    }

    #[test]
    fn frame_shows_every_corner_from_any_side() {
        let mut camera = camera();
        let piece = Bounds { min: DVec3::new(150.0, 10.0, 0.0), max: DVec3::new(175.0, 30.0, 60.0) };
        for yaw in (0..360).step_by(30) {
            for pitch in [-90.0, -30.0, 0.0, 45.0, 90.0] {
                camera.look(yaw as f64, pitch, piece);
                for corner in piece.corners() {
                    let pixel = camera.project(corner).unwrap();
                    assert!(pixel.x >= 0.0 && pixel.x <= 1200.0 && pixel.y >= 0.0 && pixel.y <= 800.0);
                }
            }
        }
    }

    #[test]
    fn framing_points_centers_what_is_seen() {
        let mut camera = camera();
        let points: Vec<DVec3> = [DVec3::ZERO, DVec3::new(90.0, 140.0, 60.0)]
            .into_iter()
            .flat_map(|at| Bounds { min: at, max: at + DVec3::splat(30.0) }.corners())
            .collect();
        for (yaw, pitch) in [(72.0, 24.0), (90.0, 0.0), (90.0, 90.0)] {
            camera.look(yaw, pitch, plate());
            camera.frame_points(&points, 0.2);
            let seen: Vec<DVec2> = points.iter().map(|p| camera.project(*p).unwrap()).collect();
            let low = seen.iter().copied().fold(DVec2::INFINITY, DVec2::min);
            let high = seen.iter().copied().fold(DVec2::NEG_INFINITY, DVec2::max);
            assert!(((low + high) * 0.5 - DVec2::new(600.0, 400.0)).length() < 3.0);
            assert!(((high - low) / DVec2::new(1200.0, 800.0)).max_element() < 0.82);
        }
    }

    #[test]
    fn random_navigation_never_gets_lost() {
        let mut random = Random(0x9E37_79B9_7F4A_7C15);
        for _ in 0..200 {
            let mut camera = camera();
            for _ in 0..500 {
                let pixel = DVec2::new(random.range(0.0, 1200.0), random.range(0.0, 800.0));
                let anchor = camera.fallback_anchor(pixel);
                match (random.next() * 3.0) as u8 {
                    0 => camera.pan(anchor, DVec2::new(random.range(-900.0, 900.0), random.range(-900.0, 900.0))),
                    1 => camera.zoom(anchor, random.range(0.2, 5.0)),
                    _ => camera.orbit(anchor, DVec2::new(random.range(-3.0, 3.0), random.range(-3.0, 3.0))),
                }
                assert!(camera.eye.is_finite());
                assert!(camera.sees_scene(), "{camera:?}");
                assert!(camera.focus_depth <= camera.max_distance() + 1e-6);
            }
        }
    }
}
