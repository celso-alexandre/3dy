use slicer_import::{Options, Photo, made};
use slicer_model::Document;

const SIZE: usize = 560;

fn draw(document: &Document) -> Vec<[u8; 3]> {
    let object = document.objects.values().next().expect("a piece");
    let part = &object.parts[0];
    let slots = &document.plates[0].settings.palette;
    let map = &document.plates[0].placements[0].color_map;
    let sampler = slicer_paint::canvas::Sampler::new(&part.paint.color);
    let points: Vec<[f64; 3]> = part.mesh.vertices.iter().map(|vertex| vertex.map(f64::from)).collect();
    let side = |axis: usize| points.iter().fold([f64::MAX, f64::MIN], |[low, high], point| [low.min(point[axis]), high.max(point[axis])]);
    let ([left, right], [low, high]) = (side(0), side(2));
    let scale = SIZE as f64 * 0.94 / (right - left).max(high - low);
    let mut pixels = vec![[214_u8, 216, 220]; SIZE * SIZE];
    let mut depth = vec![f64::MAX; SIZE * SIZE];
    for (index, triangle) in part.mesh.triangles.iter().enumerate() {
        let corners = triangle.map(|vertex| points[vertex as usize]);
        let at = corners.map(|point| [(point[0] - (left + right) / 2.0) * scale + SIZE as f64 / 2.0, SIZE as f64 * 0.97 - (point[2] - low) * scale]);
        let area = (at[1][0] - at[0][0]) * (at[2][1] - at[0][1]) - (at[2][0] - at[0][0]) * (at[1][1] - at[0][1]);
        if area.abs() < 1e-9 {
            continue;
        }
        let range = |axis: usize| {
            let values = at.map(|point| point[axis]);
            (values.iter().fold(f64::MAX, |a, b| a.min(*b)).floor().max(0.0) as usize, values.iter().fold(f64::MIN, |a, b| a.max(*b)).ceil().min(SIZE as f64 - 1.0).max(0.0) as usize)
        };
        for y in range(1).0..=range(1).1 {
            for x in range(0).0..=range(0).1 {
                let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                let b = ((px - at[0][0]) * (at[2][1] - at[0][1]) - (at[2][0] - at[0][0]) * (py - at[0][1])) / area;
                let c = ((at[1][0] - at[0][0]) * (py - at[0][1]) - (px - at[0][0]) * (at[1][1] - at[0][1])) / area;
                let shares = [1.0 - b - c, b, c];
                let deep: f64 = (0..3).map(|corner| corners[corner][1] * shares[corner]).sum();
                if shares.iter().any(|share| *share < -1e-6) || deep >= depth[y * SIZE + x] {
                    continue;
                }
                depth[y * SIZE + x] = deep;
                let state = sampler.color(&part.paint.color, index, shares.map(|share| share as f32));
                let id = if state == 0 { part.color.unwrap_or(object.color) } else { slicer_model::ColorId(state) };
                let color = slots[usize::from(map[&id].0)].color;
                pixels[y * SIZE + x] = [color.red, color.green, color.blue];
            }
        }
    }
    pixels
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let [model, photo, out] = &arguments[..] else { panic!("MODEL.glb PHOTO.png OUT.ppm") };
    let catalog = slicer_profiles::Catalog::installed().expect("profiles");
    let machines = catalog.machines();
    let bytes = std::fs::read(model).expect("a model");
    let photo = Photo::read(&std::fs::read(photo).expect("a photo")).expect("a picture");
    let options = Options::new(&catalog.targets[0], &machines);
    let both = [None, Some(&photo)].map(|photo| {
        let start = std::time::Instant::now();
        let made = made("x", &bytes, 60.0, photo, &options).expect("made");
        let colors: Vec<String> = made.document.plates[0].settings.palette.iter().map(|slot| format!("#{:02x}{:02x}{:02x}", slot.color.red, slot.color.green, slot.color.blue)).collect();
        println!("photo={} {colors:?} filled {:?} triangles {} repairs {:?} {:.1?}", photo.is_some(), made.report.filled, made.report.triangles, made.report.repairs, start.elapsed());
        if photo.is_some() {
            let project = |known: &_| slicer_project::write(&made.document, known, &Default::default());
            slicer_threemf::save(&made.document, None, &project, std::path::Path::new(&format!("{out}.3mf"))).expect("saves");
        }
        draw(&made.document)
    });
    let mut text = format!("P6 {} {SIZE} 255\n", SIZE * 2).into_bytes();
    for row in 0..SIZE {
        both.iter().for_each(|pixels| text.extend(pixels[row * SIZE..(row + 1) * SIZE].iter().flatten()));
    }
    std::fs::write(out, text).expect("written");
}
