use std::path::Path;
use std::time::Instant;

use slicer_editor::{Batch, Editor, Origin};
use slicer_import::{Cutting, Into, Options, Pins, Plane, cut, join, lay_flat, open};
use slicer_model::{Document, Mesh};
use slicer_profiles::Catalog;

const SIZE: usize = 420;

fn picture(document: &Document) -> Vec<[u8; 3]> {
    let mut pixels = vec![[255u8; 3]; SIZE * SIZE];
    let mut depth = vec![f64::MIN; SIZE * SIZE];
    let mut solid: Vec<([[f64; 3]; 3], [u8; 3])> = Vec::new();
    let plate = &document.plates[0];
    for placement in &plate.placements {
        let object = &document.objects[&placement.object];
        for part in object.parts.iter().filter(|part| part.kind == slicer_model::PartKind::Normal) {
            let sampler = slicer_paint::canvas::Sampler::new(&part.paint.color);
            let through = |point: [f64; 3], by: &slicer_model::Transform| -> [f64; 3] {
                std::array::from_fn(|axis| (0..3).map(|row| point[row] * by.0[row * 3 + axis]).sum::<f64>() + by.0[9 + axis])
            };
            for (index, triangle) in part.mesh.triangles.iter().enumerate() {
                let corners = triangle.map(|vertex| through(through(part.mesh.vertices[vertex as usize].map(f64::from), &part.transform), &placement.transform));
                let state = sampler.color(&part.paint.color, index, [0.34, 0.33, 0.33]);
                let id = if state == 0 { part.color.unwrap_or(object.color) } else { slicer_model::ColorId(state) };
                let color = placement.color_map.get(&id).and_then(|slot| plate.settings.palette.get(usize::from(slot.0))).map_or([200, 0, 200], |slot| [slot.color.red, slot.color.green, slot.color.blue]);
                solid.push((corners, color));
            }
        }
    }
    let (mut low, mut high) = ([f64::MAX; 3], [f64::MIN; 3]);
    for point in solid.iter().flat_map(|(corners, _)| corners) {
        for axis in 0..3 {
            low[axis] = low[axis].min(point[axis]);
            high[axis] = high[axis].max(point[axis]);
        }
    }
    let half = (0..3).map(|axis| high[axis] - low[axis]).fold(0.0, f64::max) * 0.72;
    let middle: [f64; 3] = std::array::from_fn(|axis| (low[axis] + high[axis]) / 2.0);
    let view = |point: [f64; 3]| {
        let [x, y, z] = std::array::from_fn(|axis| (point[axis] - middle[axis]) / half);
        let (a, b) = (x * 0.87 + y * 0.5, -x * 0.5 + y * 0.87);
        [(a + 1.0) * SIZE as f64 / 2.0, (1.0 - (z * 0.87 + b * 0.5)) * SIZE as f64 / 2.0, z * 0.5 - b * 0.87]
    };
    for (corners, color) in &solid {
        let [a, b, c] = corners.map(view);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let edge = |p: [f64; 3], q: [f64; 3]| [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
        let (u, v) = (edge(a, b), edge(a, c));
        let normal = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
        let size = normal.iter().map(|value| value * value).sum::<f64>().sqrt().max(1e-12);
        let light = 0.35 + 0.65 * ((normal[2].abs() * 0.75 + normal[0] * normal[2].signum() * 0.35 - normal[1] * normal[2].signum() * 0.45) / size).clamp(0.0, 1.0);
        let range = |axis: usize| (a[axis].min(b[axis]).min(c[axis]).max(0.0) as usize)..=(a[axis].max(b[axis]).max(c[axis]).ceil().max(0.0) as usize).min(SIZE - 1);
        for y in range(1) {
            for x in range(0) {
                let (px, py) = (x as f64, y as f64);
                let u = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                let v = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                let w = 1.0 - u - v;
                let near = u * a[2] + v * b[2] + w * c[2];
                if u >= -1e-6 && v >= -1e-6 && w >= -1e-6 && near > depth[y * SIZE + x] {
                    depth[y * SIZE + x] = near;
                    pixels[y * SIZE + x] = color.map(|value| ((f64::from(value) * 0.92 + 16.0) * light) as u8);
                }
            }
        }
    }
    pixels
}

fn save(path: &str, looks: &[Vec<[u8; 3]>]) {
    let mut pixels = vec![0u8; SIZE * SIZE * 3 * looks.len()];
    for (column, look) in looks.iter().enumerate() {
        for (at, pixel) in look.iter().enumerate() {
            let to = ((at / SIZE) * SIZE * looks.len() + column * SIZE + at % SIZE) * 3;
            pixels[to..to + 3].copy_from_slice(pixel);
        }
    }
    let mut encoder = png::Encoder::new(std::fs::File::create(path).expect("file"), (SIZE * looks.len()) as u32, SIZE as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().expect("header").write_image_data(&pixels).expect("pixels");
}

fn volume(mesh: &Mesh) -> f64 {
    let at = |vertex: u32| mesh.vertices[vertex as usize].map(f64::from);
    let triple = |[a, b, c]: [[f64; 3]; 3]| a[0] * (b[1] * c[2] - b[2] * c[1]) - a[1] * (b[0] * c[2] - b[2] * c[0]) + a[2] * (b[0] * c[1] - b[1] * c[0]);
    mesh.triangles.iter().map(|triangle| triple(triangle.map(at)) / 6.0).sum()
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let catalog = Catalog::installed().expect("catalog");
    let (target, machines) = (&catalog.targets[1.min(catalog.targets.len() - 1)], catalog.machines());
    let folder = arguments[0].as_str();
    for (index, path) in arguments[1..].iter().enumerate() {
        let started = Instant::now();
        let options = Options::new(target, &machines);
        let found = match open(Path::new(path), &options) {
            Ok(found) => found,
            Err(error) => {
                println!("{index} {error}");
                continue;
            }
        };
        let took = started.elapsed().as_millis();
        let report = &found.report;
        let repairs = report.repairs;
        println!(
            "{index} {:?} {:?} size {:.1?} -> {:.1?} tris {} {repairs:?} turned {} colors {}/{} specks {} notes {:?} ms {took}",
            report.kind, report.units, report.written_size, report.size, report.triangles, report.was_turned, report.colors, report.colors_found, report.specks_removed, report.notes
        );
        if folder == "-" {
            continue;
        }
        let document = found.document;
        let run = |document: &Document, commands| {
            let mut editor = Editor::new(document.clone());
            editor.set_machines(machines.clone());
            editor.run(Batch::new(Origin::Person, "step", commands)).unwrap_or_else(|error| panic!("{error:?}"));
            editor.document().clone()
        };
        let mut looks = vec![picture(&document)];
        let piece = document.plates[0].placements[0].id.clone();
        let mesh = &document.objects.values().next().expect("object").parts[0].mesh;
        let at = [document.plates[0].placements[0].transform.0[9], document.plates[0].placements[0].transform.0[10], report.size[2] * 0.52];
        let plane = Plane { point: at, normal: [0.0, 0.1, 1.0] };
        let names = ["Lower", "Upper", "Pin"].map(str::to_owned);
        let cutting = Cutting { plane, pins: Some(Pins { count: 2, diameter: None }), lay: None, names, new_plate: "Rest".into() };
        let started = Instant::now();
        match cut(&document, &piece, &cutting, &machines) {
            Ok(done) => {
                let took = started.elapsed().as_millis();
                let sum: f64 = done.halves.iter().map(|half| volume(&half.parts[0].mesh)).sum();
                println!("   cut {:?} volume {:.1} -> {sum:.1} ms {took}", done.report, volume(mesh));
                looks.push(picture(&run(&document, done.commands)));
            }
            Err(problem) => println!("   cut {problem:?}"),
        }
        let command = lay_flat(&document, &piece, 0, mesh.triangles.len() / 3, 2.0);
        looks.push(command.map_or_else(|| picture(&document), |command| picture(&run(&document, vec![command]))));
        let plate = document.plates[0].id.clone();
        match join(&document, &document, &Into::Plate(plate), Some(target), &machines) {
            Ok(joined) => looks.push(picture(&run(&document, joined.commands))),
            Err(problem) => println!("   join {problem:?}"),
        }
        save(&format!("{folder}/{index}.png"), &looks);
    }
}
