use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use slicer_model::PartKind;
use slicer_paint::{Parts, Pull, Shades, Stroke, Surface, canvas, spread};

const WOBBLE: f32 = 2.5;
const NONE: u32 = u32::MAX;

struct Piece {
    surface: Surface,
    truth: Vec<Shades>,
    base: u8,
    painted: f32,
    colors: usize,
}

struct Random(u64);

impl Random {
    fn next(&mut self) -> f32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 40) as f32 / (1u64 << 24) as f32
    }
}

fn minus(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|axis| a[axis] - b[axis])
}

fn size(a: [f32; 3]) -> f32 {
    a.iter().map(|value| value * value).sum::<f32>().sqrt()
}

fn load(path: &str) -> Option<(Piece, u128)> {
    let package = slicer_package::Package::read(Path::new(path)).ok()?;
    let document = slicer_threemf::load(package).ok()?.document;
    let (object, part) = document
        .objects
        .values()
        .flat_map(|object| object.parts.iter().map(move |part| (object, part)))
        .filter(|(_, part)| part.kind == PartKind::Normal && !part.paint.color.is_empty())
        .max_by_key(|(_, part)| part.paint.color.painted().count())?;
    let own = part.color.unwrap_or(object.color).0;
    let started = Instant::now();
    let surface = Surface::new(&part.mesh);
    let prepared = started.elapsed().as_millis();
    let mut truth = canvas::read(&surface, &part.paint.color);
    truth.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
    let mut sums = [0.0f32; 256];
    for (face, shades) in truth.iter().enumerate() {
        shades.iter().for_each(|shade| sums[*shade as usize] += surface.areas[face] / 4.0);
    }
    let base = (0..256).max_by(|a, b| sums[*a].total_cmp(&sums[*b]))? as u8;
    let total: f32 = sums.iter().sum();
    let painted = total - sums[base as usize];
    if total.is_nan() || painted <= total * 0.002 {
        return None;
    }
    let colors = truth.iter().flatten().map(|shade| *shade as usize + 1).max()?;
    Some((Piece { surface, truth, base, painted, colors }, prepared))
}

fn most(shades: &Shades) -> u8 {
    *shades.iter().max_by_key(|shade| shades.iter().filter(|other| other == shade).count()).expect("four shades")
}

fn groups(surface: &Surface, kind: impl Fn(usize) -> Option<u8>) -> Vec<(f32, u8, Vec<u32>)> {
    let mut seen = vec![false; surface.areas.len()];
    let mut result = Vec::new();
    for start in 0..seen.len() {
        let Some(own) = kind(start).filter(|_| !seen[start]) else { continue };
        seen[start] = true;
        let mut found = vec![start as u32];
        let mut at = 0;
        while at < found.len() {
            for link in surface.links(found[at] as usize) {
                let other = link.other as usize;
                if !seen[other] && kind(other) == Some(own) {
                    seen[other] = true;
                    found.push(other as u32);
                }
            }
            at += 1;
        }
        result.push((found.iter().map(|face| surface.areas[*face as usize]).sum(), own, found));
    }
    result
}

fn without_specks(piece: &Piece, least: f32) -> Vec<Shades> {
    let mut truth = piece.truth.clone();
    let surface = &piece.surface;
    let mut found = groups(surface, |face| Some(most(&piece.truth[face])));
    found.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (area, own, faces) in found.into_iter().filter(|group| group.0 < least) {
        let mut around = [0.0f32; 256];
        for face in &faces {
            for link in surface.links(*face as usize) {
                let other = most(&truth[link.other as usize]);
                if other != own {
                    around[other as usize] += link.length;
                }
            }
        }
        let best = (0..256).max_by(|a, b| around[*a].total_cmp(&around[*b])).expect("colors");
        if area > 0.0 && around[best] > 0.0 {
            faces.iter().for_each(|face| truth[*face as usize] = [best as u8; 4]);
        }
    }
    truth
}

fn flood(surface: &Surface, starts: &[u32], inside: impl Fn(usize) -> bool, price: impl Fn(usize) -> f32) -> (Vec<(u32, f32)>, std::collections::HashMap<u32, u32>) {
    let mut costs = std::collections::HashMap::new();
    let mut from = std::collections::HashMap::new();
    let mut done = Vec::new();
    let mut queue: BinaryHeap<Reverse<(u64, u32)>> = starts.iter().map(|face| Reverse((0, *face))).collect();
    starts.iter().for_each(|face| {
        costs.insert(*face, 0.0f32);
    });
    while let Some(Reverse((key, face))) = queue.pop() {
        let cost = costs[&face];
        if (cost * 1024.0) as u64 != key {
            continue;
        }
        done.push((face, cost));
        for link in surface.links(face as usize).iter().filter(|link| inside(link.other as usize)) {
            let step = size(minus(surface.centers[face as usize], surface.centers[link.other as usize])).max(1e-4);
            let next = cost + step * price(link.other as usize);
            if next < costs.get(&link.other).copied().unwrap_or(f32::INFINITY) {
                costs.insert(link.other, next);
                from.insert(link.other, face);
                queue.push(Reverse(((next * 1024.0) as u64, link.other)));
            }
        }
    }
    (done, from)
}

fn brush() -> f32 {
    std::env::var("BRUSH").ok().and_then(|text| text.parse().ok()).unwrap_or(0.8)
}

fn draw_stroke(piece: &Piece, truth: &[Shades], color: u8, region: &[u32], wobble: f32, random: &mut Random) -> Option<Stroke> {
    let surface = &piece.surface;
    let own = |face: usize| most(&truth[face]) == color;
    let mut member = std::collections::HashSet::with_capacity(region.len());
    member.extend(region.iter().copied());
    let edge: Vec<u32> =
        region.iter().copied().filter(|face| surface.links(*face as usize).iter().any(|link| !own(link.other as usize))).collect();
    let mut room: std::collections::HashMap<u32, f32> = std::collections::HashMap::new();
    if edge.is_empty() {
        region.iter().for_each(|face| {
            room.insert(*face, 8.0);
        });
    } else {
        room.extend(flood(surface, &edge, |face| member.contains(&(face as u32)), |_| 1.0).0);
    }
    let wide = |face: u32| room.get(&face).copied().unwrap_or(0.0) + 0.5 * surface.areas[face as usize].sqrt();
    let start = *region.iter().max_by(|a, b| wide(**a).total_cmp(&wide(**b)))?;
    let widest = wide(start);
    let walk = |start: u32| flood(surface, &[start], |face| member.contains(&(face as u32)), |face| (widest / wide(face as u32).max(1e-3)).min(20.0));
    let far = |done: &[(u32, f32)]| done.iter().rfind(|(face, _)| wide(*face) > widest * 0.5).map_or(start, |last| last.0);
    let first = far(&walk(start).0);
    let (done, from) = walk(first);
    let mut path = vec![far(&done)];
    while let Some(next) = from.get(path.last()?) {
        path.push(*next);
    }
    let mut widths: Vec<f32> = path.iter().map(|face| wide(*face)).collect();
    widths.sort_by(f32::total_cmp);
    let radius = (widths[widths.len() / 2] * brush()).clamp(0.25, 12.0);
    let reach = wobble.min(radius * 0.6);
    let mut points = Vec::new();
    let mut shift = [[0.0f32; 3]; 2];
    let every = (reach * 2.0).max(radius);
    let mut passed = every;
    for (index, face) in path.iter().enumerate() {
        let center = surface.centers[*face as usize];
        if index > 0 {
            passed += size(minus(center, surface.centers[path[index - 1] as usize]));
        }
        if passed >= every {
            passed = 0.0;
            shift = [shift[1], std::array::from_fn(|_| (random.next() * 2.0 - 1.0) * reach)];
        }
        let share = passed / every;
        let target: [f32; 3] = std::array::from_fn(|axis| center[axis] + shift[0][axis] * (1.0 - share) + shift[1][axis] * share);
        let mut at = *face as usize;
        loop {
            let near = |face: usize| size(minus(surface.centers[face], target));
            let best = surface.links(at).iter().map(|link| link.other as usize).min_by(|a, b| near(*a).total_cmp(&near(*b)));
            match best.filter(|best| near(*best) < near(at)) {
                Some(best) => at = best,
                None => break,
            }
        }
        let point = surface.centers[at];
        if points.last().is_none_or(|(_, last): &(u32, [f32; 3])| size(minus(*last, point)) > radius * 0.15) {
            points.push((at as u32, point));
        }
    }
    Some(Stroke { points, radius, color })
}

type Try = (f32, Vec<(u32, Shades)>, u32);

struct Course {
    wrong: Vec<f32>,
    strokes: usize,
    slowest: u128,
    shown: Vec<Shades>,
}

fn person(piece: &Piece, truth: &[Shades], parts: &Parts, tools: (bool, bool), wobble: f32, pull: &Pull, most_actions: usize) -> Course {
    let surface = &piece.surface;
    let (nodes, colors) = (parts.parents.len(), piece.colors);
    let mut random = Random(0x9E37_79B9_7F4A_7C15);
    let mut wanted = vec![0.0f32; nodes * colors];
    for (face, patch) in parts.patches.iter().enumerate() {
        for shade in truth[face] {
            wanted[*patch as usize * colors + shade as usize] += surface.areas[face] / 4.0;
        }
    }
    for node in 0..nodes {
        if parts.parents[node] != NONE {
            for color in 0..colors {
                wanted[parts.parents[node] as usize * colors + color] += wanted[node * colors + color];
            }
        }
    }
    let mut course = Course { wrong: Vec::new(), strokes: 0, slowest: 0, shown: vec![[piece.base; 4]; truth.len()] };
    let mut skipped = std::collections::HashSet::new();
    let mut tried: Option<Try> = None;
    while course.wrong.len() <= most_actions {
        let mut right = vec![0.0f32; nodes];
        let mut wrong = 0.0;
        for (face, patch) in parts.patches.iter().enumerate() {
            let good = (0..4).filter(|at| course.shown[face][*at] == truth[face][*at]).count() as f32 / 4.0;
            right[*patch as usize] += good * surface.areas[face];
            wrong += (1.0 - good) * surface.areas[face];
        }
        for node in 0..nodes {
            if parts.parents[node] != NONE {
                right[parts.parents[node] as usize] += right[node];
            }
        }
        if let Some((before, undo, first)) = tried.take().filter(|(before, _, _)| wrong > before * 0.9999) {
            undo.into_iter().for_each(|(face, shades)| course.shown[face as usize] = shades);
            skipped.insert(first);
            course.wrong.extend([100.0 * wrong / piece.painted, 100.0 * before / piece.painted]);
            continue;
        }
        course.wrong.push(100.0 * wrong / piece.painted);
        if wrong <= 0.01 * piece.painted {
            break;
        }
        let mut click = (piece.painted * 1e-6, 0, 0u8);
        if tools.0 {
            for node in (0..nodes).filter(|node| parts.is_stop(*node as u32)) {
                for color in 0..colors {
                    let gain = wanted[node * colors + color] - right[node];
                    if gain > click.0 {
                        click = (gain, node, color as u8);
                    }
                }
            }
        }
        let mut stroke = None;
        if tools.1 {
            let kind = |face: usize| {
                let bad = (0..4).filter(|at| course.shown[face][*at] != truth[face][*at]).count();
                (bad >= 2).then(|| most(&truth[face]))
            };
            let found = groups(surface, kind).into_iter().filter(|(_, _, faces)| !skipped.contains(&faces[0]));
            let largest = found.max_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((area, color, region)) = largest {
                let drawn = (area > click.0 * 0.5).then(|| draw_stroke(piece, truth, color, &region, wobble, &mut random)).flatten();
                if let Some(drawn) = drawn {
                        let long: f32 = drawn.points.windows(2).map(|pair| size(minus(pair[1].1, pair[0].1))).sum();
                        let covered = (long * 2.0 * drawn.radius + std::f32::consts::PI * drawn.radius * drawn.radius).min(area);
                        stroke = (covered * 0.7 > click.0).then_some((drawn, region[0]));
                }
            }
        }
        if let Some((stroke, first)) = stroke {
            let started = Instant::now();
            let changed = spread(surface, &course.shown, &stroke, pull);
            course.slowest = course.slowest.max(started.elapsed().as_millis());
            course.strokes += 1;
            let undo = changed.iter().map(|(face, _)| (*face, course.shown[*face as usize])).collect();
            tried = Some((wrong, undo, first));
            changed.into_iter().for_each(|(face, shades)| course.shown[face as usize] = shades);
        } else if click.0 > piece.painted * 1e-6 {
            parts.members(click.1 as u32).iter().for_each(|face| course.shown[*face as usize] = [click.2; 4]);
        } else {
            break;
        }
    }
    course
}

const PALETTE: [[u8; 3]; 12] = [
    [120, 120, 120], [235, 235, 235], [220, 50, 47], [38, 110, 210], [240, 190, 40], [60, 160, 70],
    [150, 80, 180], [240, 130, 40], [60, 200, 200], [120, 70, 30], [250, 150, 180], [40, 40, 40],
];

fn picture(path: &str, surface: &Surface, looks: &[Vec<[u8; 3]>]) {
    const SIZE: usize = 520;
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
    let (wide, tall) = (SIZE * looks.len(), SIZE * 2);
    let mut pixels = vec![255u8; wide * tall * 3];
    for row in 0..2 {
        let turn = if row == 0 { 0.45f32 } else { 0.45 + std::f32::consts::PI };
        let place = |point: [f32; 3]| {
            let local: [f32; 3] = std::array::from_fn(|axis| (point[axis] - (low[axis] + high[axis]) / 2.0) / extent);
            let (x, y) = (local[0] * turn.cos() - local[1] * turn.sin(), local[0] * turn.sin() + local[1] * turn.cos());
            let (y, z) = (y * 0.94 - local[2] * 0.34, y * 0.34 + local[2] * 0.94);
            [(x * 0.78 + 0.5) * SIZE as f32, (0.5 - z * 0.78) * SIZE as f32, y]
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


fn after(wrong: &[f32], actions: usize) -> f32 {
    wrong[actions.min(wrong.len() - 1)]
}

fn reached(wrong: &[f32], goal: f32) -> String {
    wrong.iter().position(|wrong| *wrong <= goal).map_or("-".into(), |actions| actions.to_string())
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let list = std::fs::read_to_string(&arguments[0]).expect("list");
    let threads: usize = arguments[1].parse().expect("threads");
    let actions: usize = arguments[2].parse().expect("actions");
    let modes = &arguments[3];
    let folder = arguments.get(4).filter(|folder| *folder != "-");
    let mut pull = Pull::default();
    for change in arguments.iter().skip(5) {
        let (name, value) = change.split_once('=').expect("name=value");
        let value: f32 = value.parse().expect("number");
        match name {
            "concave" => pull.concave = value,
            "convex" => pull.convex = value,
            "painted" => pull.painted = value,
            _ => pull.reach = value,
        }
    }
    let files: Vec<(&str, &str)> = list.lines().filter_map(|line| line.split_once('\t')).collect();
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some((index, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Some((piece, prepared)) = load(path) else { continue };
                    let started = Instant::now();
                    let parts = Parts::new(&piece.surface, None);
                    let parted = started.elapsed().as_millis();
                    let clean = without_specks(&piece, 1.0);
                    let started = Instant::now();
                    let steps = 2000;
                    let mut touched = 0usize;
                    for step in 0..steps {
                        let stops = parts.stops(step * piece.truth.len() / steps);
                        touched += parts.members(stops[stops.len() / 2]).len();
                    }
                    let hover = started.elapsed().as_micros() as f32 / steps as f32;
                    for mode in modes.chars() {
                        let truth = if mode.is_uppercase() { &clean } else { &piece.truth };
                        let (tools, wobble) = match mode.to_ascii_lowercase() {
                            'c' => ((true, false), 0.0),
                            's' => ((false, true), WOBBLE),
                            'p' => ((true, true), 0.0),
                            _ => ((true, true), WOBBLE),
                        };
                        let regions = groups(&piece.surface, |face| Some(most(&truth[face])).filter(|shade| *shade != piece.base));
                        let regions = regions.iter().filter(|region| region.0 >= 1.0).count();
                        let course = person(&piece, truth, &parts, tools, wobble, &pull, actions);
                        let marks = [5, 10, 20, 40].map(|actions| format!("{:.1}", after(&course.wrong, actions))).join(" ");
                        let _guard = print.lock().expect("lock");
                        println!(
                            "{mode} {index} {} {} {regions} | {} {} | {marks} | {} {} | {prepared} {parted} {} {hover:.0} {}",
                            piece.truth.len(),
                            piece.surface.shell_count,
                            reached(&course.wrong, 5.0),
                            reached(&course.wrong, 1.0),
                            course.wrong.len() - 1,
                            course.strokes,
                            course.slowest,
                            touched / steps
                        );
                        if let Some(folder) = folder {
                            let color = |list: &[Shades]| list.iter().map(|shades| PALETTE[most(shades) as usize % 12]).collect::<Vec<_>>();
                            let wrong = course.shown.iter().zip(truth).map(|(a, b)| if most(a) == most(b) { [215, 215, 215] } else { [230, 0, 60] });
                            let looks = [color(truth), color(&course.shown), wrong.collect()];
                            picture(&format!("{folder}/{index}-{mode}.png"), &piece.surface, &looks);
                        }
                    }
                }
            });
        }
    });
}
