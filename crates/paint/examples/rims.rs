use std::path::Path;

use slicer_model::PartKind;
use slicer_paint::{Parts, Rims, Shades, Surface, along, canvas, main_shade};

const SIZE: usize = 560;
const NEW: u8 = 99;
fn picture(path: &str, surface: &Surface, looks: &[Vec<[u8; 3]>], center: [f32; 3], normal: [f32; 3], zoom: f32) {
    let corners: Vec<_> = surface.corners.iter().map(|triangle| triangle.map(|vertex| surface.vertices[vertex as usize])).collect();
    let mut low = [f32::MAX; 3];
    let mut high = [f32::MIN; 3];
    for point in corners.iter().flatten() {
        for axis in 0..3 {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    let extent = (0..3).map(|axis| high[axis] - low[axis]).fold(0.0, f32::max);
    let (wide, tall) = (SIZE * looks.len(), SIZE);
    let mut pixels = vec![255u8; wide * tall * 3];
    for row in 0..1 {
        let turn = std::f32::consts::FRAC_PI_2 * -1.0 - normal[1].atan2(normal[0]);
        let place = |point: [f32; 3]| {
            let local: [f32; 3] = std::array::from_fn(|axis| (point[axis] - center[axis]) / extent * zoom);
            let (x, y) = (local[0] * turn.cos() - local[1] * turn.sin(), local[0] * turn.sin() + local[1] * turn.cos());
            let (y, z) = (y * 0.94 - local[2] * 0.34, y * 0.34 + local[2] * 0.94);
            [(x + 0.5) * SIZE as f32, (0.5 - z) * SIZE as f32, y]
        };
        let mut depth = vec![f32::MAX; SIZE * SIZE];
        let mut face_at = vec![u32::MAX; SIZE * SIZE];
        for (face, triangle) in corners.iter().enumerate() {
            let [a, b, c] = triangle.map(place);
            let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            let range = |axis: usize| {
                let (least, most) = (a[axis].min(b[axis]).min(c[axis]), a[axis].max(b[axis]).max(c[axis]));
                least.floor().max(0.0) as usize..=(most.ceil().max(0.0) as usize).min(SIZE - 1)
            };
            for y in range(1) {
                for x in range(0) {
                    let (px, py) = (x as f32, y as f32);
                    let u = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                    let v = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                    let w = 1.0 - u - v;
                    if u >= -0.01 && v >= -0.01 && w >= -0.01 {
                        let near = u * a[2] + v * b[2] + w * c[2];
                        if near < depth[y * SIZE + x] {
                            depth[y * SIZE + x] = near;
                            face_at[y * SIZE + x] = face as u32;
                        }
                    }
                }
            }
        }
        for (at, face) in face_at.iter().enumerate().filter(|(_, face)| **face != u32::MAX) {
            let normal = surface.normals[*face as usize];
            let light = 0.62 + 0.38 * (normal[0] * 0.3 * turn.cos() + normal[2] * 0.6 - normal[1] * 0.5 * turn.cos()).clamp(-1.0, 1.0);
            for (column, look) in looks.iter().enumerate() {
                let to = ((row * SIZE + at / SIZE) * wide + column * SIZE + at % SIZE) * 3;
                for channel in 0..3 {
                    pixels[to + channel] = (f32::from(look[*face as usize][channel]) * light) as u8;
                }
            }
        }
    }
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("picture"));
    let mut encoder = png::Encoder::new(file, wide as u32, tall as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().expect("header").write_image_data(&pixels).expect("pixels");
}

struct Case {
    score: f32,
    file: usize,
    text: String,
    looks: [Vec<u8>; 4],
    center: [f32; 3],
    normal: [f32; 3],
    colors: Vec<[u8; 3]>,
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let folder = &arguments[0];
    let most: usize = arguments[1].parse().expect("number");
    let paths: Vec<String> = std::io::stdin().lines().map_while(Result::ok).collect();
    let (mut fills, mut taking, mut slowest) = (0, 0, 0);
    for (file, path) in paths.iter().enumerate() {
        let path = path.rsplit('\t').next().unwrap_or_default();
        let Some(document) = slicer_package::Package::read(Path::new(path)).ok().and_then(|package| slicer_threemf::load(package).ok()).map(|loaded| loaded.document) else { continue };
        let parts = document.objects.values().flat_map(|object| object.parts.iter().map(move |part| (object, part)));
        let Some((object, part)) = parts.filter(|(_, part)| part.kind == PartKind::Normal && !part.paint.color.is_empty()).max_by_key(|(_, part)| part.mesh.triangles.len()) else { continue };
        let surface = Surface::new(&part.mesh);
        let own = part.color.unwrap_or(object.color).0;
        let mut shades = canvas::read(&surface, &part.paint.color);
        shades.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
        let mut colors = vec![[190, 190, 190]; 256];
        let placed = document.plates.iter().flat_map(|plate| plate.placements.iter().map(move |placement| (plate, placement))).find(|(_, placement)| placement.object == object.id);
        for (color, slot) in placed.iter().flat_map(|(_, placement)| &placement.color_map) {
            let color_of = placed.map(|(plate, _)| plate.settings.palette[usize::from(slot.0)].color).expect("placed");
            colors[usize::from(color.0)] = [color_of.red, color_of.green, color_of.blue].map(|value| value.max(40));
        }
        colors[usize::from(NEW)] = [255, 0, 200];
        colors[100] = [255, 230, 0];
        let kind: Vec<u8> = shades.iter().map(main_shade).collect();
        let numbers = Parts::new(&surface, None).numbered(24);
        let count = numbers.iter().filter(|number| **number != u32::MAX).max().map_or(0, |most| *most + 1);
        let mut cases: Vec<Case> = Vec::new();
        for number in 0..count {
            let faces: Vec<u32> = (0..kind.len() as u32).filter(|face| numbers[*face as usize] == number).collect();
            let mut sums = [0.0f32; 256];
            faces.iter().for_each(|face| sums[usize::from(kind[*face as usize])] += surface.areas[*face as usize]);
            let changes: Vec<(u32, Shades)> = faces.iter().map(|face| (*face, [NEW; 4])).collect();
            let started = std::time::Instant::now();
            let found = along(&surface, &shades, &changes, |_| 15, &Rims::of_area(1.0));
            slowest = slowest.max(started.elapsed().as_millis());
            fills += 1;
            if found.changes.is_empty() {
                continue;
            }
            taking += 1;
            let mut plain = kind.clone();
            faces.iter().for_each(|face| plain[*face as usize] = NEW);
            let (mut after, mut marks) = (plain.clone(), kind.clone());
            found.changes.iter().for_each(|(face, new)| {
                after[*face as usize] = main_shade(new);
                marks[*face as usize] = 100;
            });
            let size: f32 = faces.iter().map(|face| surface.areas[*face as usize]).sum();
            let took = started.elapsed().as_millis();
            let text = format!("{took} ms, {} leaves, part {} of {size:.0} mm2, taken {:.2} mm2, undecided {:.2} mm2", kind.len(), number + 1, found.area, found.undecided_area);
            println!("ROW file {file} {text}");
            let largest = found.changes.iter().max_by(|a, b| {
                surface.areas[a.0 as usize].total_cmp(&surface.areas[b.0 as usize])
            });
            let face = largest.map_or(0, |(face, _)| *face as usize);
            cases.push(Case { score: found.area, file, text, looks: [kind.clone(), plain, after, marks], center: surface.centers[face], normal: surface.normals[face], colors: colors.clone() });
        }
        cases.sort_by(|a, b| b.score.total_cmp(&a.score));
        for (at, case) in cases.iter().take(most).enumerate() {
            let looks = case.looks.clone().map(|look| look.iter().map(|shade| case.colors[usize::from(*shade)]).collect::<Vec<_>>());
            picture(&format!("{folder}/{:02}-{at}.png", case.file), &surface, &looks, case.center, case.normal, 2.6);
            println!("PICTURE {:02}-{at} {}", case.file, case.text);
        }
    }
    println!("ROW fills {fills} with something taken {taking} slowest {slowest} ms");
}
