use std::collections::HashMap;
use std::path::Path;
use std::time::Instant;

use slicer_editor::{Batch, Editor, Origin};
use slicer_import::{Replacing, replace_piece};
use slicer_editor::Command;
use slicer_model::{Color, ColorId, Document, Mesh, Object, ObjectId, Paint, PartKind, Placement, Transform};
use slicer_paint::{Surface, canvas, main_shade};

fn open(path: &str) -> Option<Document> {
    slicer_threemf::load(slicer_package::Package::read(Path::new(path)).ok()?).ok().map(|loaded| loaded.document)
}

fn largest(document: &Document) -> Option<ObjectId> {
    let size = |id: &ObjectId| document.objects.get(id).map_or(0, |object| object.parts.iter().map(|part| part.mesh.triangles.len()).sum::<usize>());
    document.plates.iter().flat_map(|plate| &plate.placements).map(|placement| &placement.object).max_by_key(|id| size(id)).cloned()
}

type Point = [f64; 3];

const MOST_DOTS: usize = 4_000_000;

struct Dot {
    at: Point,
    normal: Point,
    color: Color,
    area: f64,
}

fn turned(point: Point, by: &Transform, shift: f64) -> Point {
    std::array::from_fn(|axis| (0..3).map(|row| point[row] * by.0[row * 3 + axis]).sum::<f64>() + by.0[9 + axis] * shift)
}

fn dots(mesh: &Mesh, paint: &Paint, base: ColorId, transform: &Transform, shape: &Transform, colors: impl Fn(ColorId) -> Color, step: f64) -> Vec<Dot> {
    let surface = Surface::new(mesh);
    let shades = canvas::read(&surface, paint);
    let mut found = Vec::new();
    let mut most = MOST_DOTS;
    for (face, shade) in shades.iter().enumerate() {
        if found.len() > most {
            found = thinned(found, step);
            most = found.len() * 2 + MOST_DOTS;
        }
        let [a, b, c] = surface.corners[face].map(|corner| turned(turned(surface.vertices[corner as usize].map(f64::from), transform, 1.0), shape, 0.0));
        let side = |to: Point| -> Point { std::array::from_fn(|axis| to[axis] - a[axis]) };
        let (along, up) = (side(b), side(c));
        let normal: Point = std::array::from_fn(|axis| along[(axis + 1) % 3] * up[(axis + 2) % 3] - along[(axis + 2) % 3] * up[(axis + 1) % 3]);
        let long = |side: Point| side.iter().map(|value| value * value).sum::<f64>().sqrt();
        let area = long(normal) / 2.0;
        let shown = main_shade(shade);
        let color = colors(if shown == 0 { base } else { ColorId(shown) });
        let count = (long(along).max(long(up)) / step).ceil().clamp(1.0, 60.0) as usize;
        for row in 0..count {
            for column in 0..count - row {
                let [first, second] = [column, row].map(|place| (place as f64 + 1.0 / 3.0) / count as f64);
                let at = std::array::from_fn(|axis| a[axis] + along[axis] * first + up[axis] * second);
                found.push(Dot { at, normal: normal.map(|value| value / (area * 2.0).max(1e-12)), color, area: area * 2.0 / (count * (count + 1)) as f64 });
            }
        }
    }
    found
}

fn thinned(dots: Vec<Dot>, step: f64) -> Vec<Dot> {
    let mut known: HashMap<([i64; 6], [u8; 4]), usize> = HashMap::new();
    let mut kept: Vec<Dot> = Vec::new();
    for dot in dots {
        let place = |axis: usize| if axis < 3 { (dot.at[axis] / step).round() as i64 } else { (dot.normal[axis - 3] * 2.0).round() as i64 };
        let Color { red, green, blue, alpha } = dot.color;
        let at = *known.entry((std::array::from_fn(place), [red, green, blue, alpha])).or_insert(kept.len());
        match kept.get_mut(at) {
            Some(own) => own.area += dot.area,
            None => kept.push(dot),
        }
    }
    kept
}

fn own_colors<'a>(document: &'a Document, placement: &'a Placement) -> impl Fn(ColorId) -> Color + 'a {
    let plate = document.plates.iter().find(|plate| plate.placements.iter().any(|own| own.id == placement.id));
    move |color| {
        let slot = placement.color_map.get(&color).copied();
        plate.zip(slot).and_then(|(plate, slot)| plate.settings.palette.get(usize::from(slot.0))).map_or(Color { red: 1, green: 2, blue: color.0, alpha: 0 }, |slot| slot.color)
    }
}

fn audit(old: &Document, object: &Object, commands: &[Command], diagonal: f64) -> String {
    let Some(placement) = old.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == object.id) else { return String::new() };
    let colors = own_colors(old, placement);
    let step = diagonal * 0.003;
    let far = diagonal * 0.012;
    let base = |color: Option<ColorId>| color.filter(|color| color.0 != 0).unwrap_or(object.color);
    let mut before = Vec::new();
    for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
        before.extend(dots(&part.mesh, &part.paint.color, base(part.color), &part.transform, &placement.transform, &colors, step));
    }
    let mut after = Vec::new();
    for command in commands {
        match command {
            Command::ReplaceMesh { part, mesh, paint, .. } => {
                let Some(own) = object.parts.iter().find(|own| slicer_editor::PartTarget::from(own.id.clone()) == *part) else { continue };
                after.extend(dots(mesh, &paint.color, base(own.color), &own.transform, &placement.transform, &colors, step));
            }
            Command::AddPart { part, .. } => after.extend(dots(&part.mesh, &part.paint.color, base(part.color), &part.transform, &placement.transform, &colors, step)),
            _ => {}
        }
    }
    let (before, after) = (thinned(before, step), thinned(after, step));
    let plain = colors(object.color);
    let cell = |at: Point| at.map(|value| (value / far).floor() as i64);
    let mut grid: HashMap<[i64; 3], Vec<u32>> = HashMap::new();
    before.iter().enumerate().for_each(|(index, dot)| grid.entry(cell(dot.at)).or_default().push(index as u32));
    let (mut painted, mut invented, mut other, mut missed, mut bare) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for dot in &after {
        let [x, y, z] = cell(dot.at);
        let (mut any, mut same) = ((f64::INFINITY, dot.color), f64::INFINITY);
        for near in (-1..=1).flat_map(|i| (-1..=1).flat_map(move |j| (-1..=1).map(move |k| [x + i, y + j, z + k]))).filter_map(|cell| grid.get(&cell)).flatten().map(|index| &before[*index as usize]) {
            if (0..3).map(|axis| near.normal[axis] * dot.normal[axis]).sum::<f64>() < 0.2 {
                continue;
            }
            let away = (0..3).map(|axis| (near.at[axis] - dot.at[axis]).powi(2)).sum::<f64>().sqrt();
            if away < any.0 {
                any = (away, near.color);
            }
            if near.color == dot.color {
                same = same.min(away);
            }
        }
        let is_plain = dot.color == plain;
        painted += if is_plain { 0.0 } else { dot.area };
        let is_near = any.0 <= far;
        let is_wrong = is_near && same > any.0 + step * 2.0;
        match (is_plain, is_near) {
            (false, false) => invented += dot.area,
            (false, true) if is_wrong => other += dot.area,
            (true, true) if is_wrong => missed += dot.area,
            (true, false) => bare += dot.area,
            _ => {}
        }
    }
    let share = |area: f64| 100.0 * area / painted.max(1e-9);
    let painted_before: f64 = before.iter().filter(|dot| dot.color != plain).map(|dot| dot.area).sum();
    format!("AUDIT painted {painted_before:.0} -> {painted:.0} mm2, where nothing was {:.2}%, other color {:.2}%, left out {:.2}%, new place left plain {bare:.0} mm2", share(invented), share(other), share(missed))
}

fn again(old: &Document, new: &Document) {
    let clock = Instant::now();
    let count = |document: &Document| document.plates.iter().map(|plate| plate.placements.len()).sum::<usize>();
    match slicer_import::replace_project(old, None, new, &Replacing::default(), None, &[]) {
        Err(problem) => println!("ROW {problem:?} objects {} and {}", old.objects.len(), new.objects.len()),
        Ok(found) => {
            let (took, report) = (clock.elapsed().as_millis(), found.report);
            let mut editor = Editor::new(old.clone());
            let before = editor.document().clone();
            let steps = found.steps.len();
            let ran = found.steps.into_iter().try_for_each(|step| editor.run(Batch::new(Origin::Person, "again", step).in_gesture(slicer_editor::GestureId(1))).map(drop));
            let after = editor.document().clone();
            let kept = old.plates.iter().flat_map(|plate| &plate.placements).all(|placement| after.plates.iter().flat_map(|plate| &plate.placements).any(|own| own.id == placement.id));
            let is_back = steps == 0 || editor.undo(Origin::Person).is_ok() && *editor.document() == before;
            println!(
                "ROW pieces {} + {} -> {} swapped {} same {} added {} gone {} failed {:?} not added {:?} left {} kept all {kept} undo {is_back} {took} ms {:?}",
                count(old), count(new), count(&after), report.swapped.len(), report.unchanged.len(), report.added.len(), report.gone.len(),
                report.failed.iter().map(|(_, _, problem)| problem).collect::<Vec<_>>(), report.not_added.iter().map(|(_, _, problem)| problem).collect::<Vec<_>>(), report.settings_left.len(), ran.is_ok()
            );
        }
    }
}

fn resized(old: &Document, folder: &Path) {
    let catalog = slicer_profiles::Catalog::installed().expect("the official apps");
    let Some(id) = largest(old) else { return };
    let object = &old.objects[&id];
    let Some(placement) = old.plates.iter().flat_map(|plate| &plate.placements).find(|placement| placement.object == id) else { return };
    if object.parts.iter().filter(|part| part.kind == PartKind::Normal).count() != 1 || object.parts.iter().all(|part| part.paint.color.is_empty()) {
        return;
    }
    let machines = catalog.machines();
    for (name, by) in [("0.5", [0.5; 3]), ("0.9", [0.9; 3]), ("1.03", [1.03; 3]), ("1.1", [1.1; 3]), ("2", [2.0; 3]), ("wider", [1.15, 1.0, 1.0]), ("taller", [1.0, 1.0, 1.2]), ("mirrored", [-1.0, 1.0, 1.0])] {
        let mut bytes = vec![0; 80];
        let count: usize = object.parts.iter().filter(|part| part.kind == PartKind::Normal).map(|part| part.mesh.triangles.len()).sum();
        bytes.extend((count as u32).to_le_bytes());
        for part in object.parts.iter().filter(|part| part.kind == PartKind::Normal) {
            for corners in &part.mesh.triangles {
                bytes.extend([0; 12]);
                let [a, b, c] = corners.map(|corner| turned(turned(part.mesh.vertices[corner as usize].map(f64::from), &part.transform, 1.0), &placement.transform, 0.0));
                for point in if name == "mirrored" { [a, c, b] } else { [a, b, c] } {
                    (0..3).for_each(|axis| bytes.extend(((point[axis] * by[axis]) as f32).to_le_bytes()));
                }
                bytes.extend([0; 2]);
            }
        }
        let path = folder.join("resized.stl");
        std::fs::write(&path, bytes).expect("written");
        let Ok(new) = slicer_import::open(&path, &slicer_import::Options::new(&catalog.targets[0], &machines)) else { continue };
        let clock = Instant::now();
        match replace_piece(old, &id, &new.document, None, &Replacing::default()) {
            Ok(found) => {
                let took = clock.elapsed().as_millis();
                let ran = Editor::new(old.clone()).run(Batch::new(Origin::Person, "replace", found.commands)).is_ok();
                let report = found.report;
                println!("ROW {name} kept {:.4} matched {:.3} lost {} turned on opening {} {:?} {:.0?} -> {:.0?} in file {:.0?} written {:.0?} {:?} {took} ms {ran}", report.paint_kept, report.matched, report.lost_places, new.report.was_turned, report.size_rule, report.size_before, report.size_after, report.size_in_file, new.report.written_size, new.report.units);
            }
            Err(problem) => println!("ROW {name} {problem:?}"),
        }
        let _ = std::fs::remove_file(path);
    }
}

fn main() {
    for line in std::io::stdin().lines().map_while(Result::ok) {
        if std::env::args().nth(1).as_deref() == Some("resized") {
            if let Some(old) = open(line.rsplit('\t').next().unwrap_or_default()) {
                println!("FILE {}", old.objects.len());
                resized(&old, Path::new(&std::env::args().nth(2).expect("a folder")));
            }
            continue;
        }
        let Some((old, new)) = line.split_once('\t').and_then(|(old, new)| Some((open(old)?, open(new)?))) else { continue };
        if std::env::args().nth(1).as_deref() == Some("project") {
            again(&old, &new);
            continue;
        }
        let (Some(object), Some(model)) = (largest(&old), largest(&new)) else { continue };
        let clock = Instant::now();
        match replace_piece(&old, &object, &new, Some(&model), &Replacing::default()) {
            Err(problem) => println!("ROW {problem:?}"),
            Ok(found) => {
                let took = clock.elapsed().as_millis();
                let report = found.report;
                let diagonal = report.size_before.iter().map(|size| size * size).sum::<f64>().sqrt();
                println!("{}", audit(&old, &old.objects[&object], &found.commands, diagonal));
                let ran = Editor::new(old).run(Batch::new(Origin::Person, "replace", found.commands)).map(|_| ()).map_err(|error| error.to_string());
                println!(
                    "ROW matched {:.2} same {} {:?} size {:.0?} -> {:.0?} paint kept {:.3} lost places {} new surface {:.0} parts {}+{}-{} {took} ms {ran:?}",
                    report.matched, report.is_same_shape, report.size_rule, report.size_before, report.size_after, report.paint_kept, report.lost_places, report.new_surface, report.parts_replaced, report.parts_added.len(), report.parts_removed.len()
                );
            }
        }
    }
}
