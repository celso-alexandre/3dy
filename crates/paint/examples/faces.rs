use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use slicer_model::{Mesh, Paint, PartKind};
use slicer_paint::{Cleanup, Eye, Layer, Outline, Pair, Shades, Spot, Surface, Symmetry, canvas, clean, main_shade};

type Point = [f32; 3];

fn minus(a: Point, b: Point) -> Point {
    std::array::from_fn(|axis| a[axis] - b[axis])
}
fn plus(a: Point, b: Point, share: f32) -> Point {
    std::array::from_fn(|axis| a[axis] + b[axis] * share)
}
fn dot(a: Point, b: Point) -> f32 {
    (0..3).map(|axis| a[axis] * b[axis]).sum()
}
fn cross(a: Point, b: Point) -> Point {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn unit(a: Point) -> Point {
    let size = dot(a, a).sqrt().max(1e-9);
    a.map(|value| value / size)
}

struct Piece {
    mesh: Mesh,
    paint: Paint,
    surface: Surface,
    shades: Vec<Shades>,
    looks: BTreeMap<u8, [u8; 3]>,
    own: u8,
}

fn load(path: &str) -> Option<Piece> {
    let package = slicer_package::Package::read(Path::new(path)).ok()?;
    let document = slicer_threemf::load(package).ok()?.document;
    let (object, part) = document
        .objects
        .values()
        .flat_map(|object| object.parts.iter().map(move |part| (object, part)))
        .filter(|(_, part)| part.kind == PartKind::Normal && !part.paint.color.is_empty())
        .max_by_key(|(_, part)| part.paint.color.painted().count())?;
    let mut looks = BTreeMap::new();
    for plate in &document.plates {
        for placement in plate.placements.iter().filter(|placement| placement.object == object.id) {
            for (color, slot) in &placement.color_map {
                if let Some(slot) = plate.settings.palette.get(usize::from(slot.0)) {
                    looks.insert(color.0, [slot.color.red, slot.color.green, slot.color.blue]);
                }
            }
        }
    }
    let own = part.color.unwrap_or(object.color).0;
    let surface = Surface::new(&part.mesh);
    let mut shades = canvas::read(&surface, &part.paint.color);
    shades.iter_mut().flatten().filter(|shade| **shade == 0).for_each(|shade| *shade = own);
    Some(Piece { mesh: (*part.mesh).clone(), paint: part.paint.color.clone(), surface, shades, looks, own })
}

fn islands(surface: &Surface, inside: impl Fn(usize) -> bool) -> Vec<Vec<u32>> {
    let mut seen = vec![false; surface.areas.len()];
    let mut result = Vec::new();
    for start in 0..seen.len() {
        if seen[start] || !inside(start) {
            continue;
        }
        seen[start] = true;
        let mut found = vec![start as u32];
        let mut at = 0;
        while at < found.len() {
            for link in surface.links(found[at] as usize) {
                if !seen[link.other as usize] && inside(link.other as usize) {
                    seen[link.other as usize] = true;
                    found.push(link.other);
                }
            }
            at += 1;
        }
        result.push(found);
    }
    result
}

struct Island {
    area: f32,
    center: Point,
    normal: Point,
    face: u32,
    size: f32,
    skin: u8,
    members: Vec<u32>,
}

fn candidates(piece: &Piece) -> Vec<(Island, Island)> {
    let surface = &piece.surface;
    let mut sums = [0.0f32; 256];
    (0..piece.shades.len()).for_each(|face| sums[main_shade(&piece.shades[face]) as usize] += surface.areas[face]);
    let mut pairs = Vec::new();
    for skin in (0..=255u8).filter(|skin| sums[*skin as usize] > 200.0) {
        let mut found = Vec::new();
        for members in islands(surface, |face| main_shade(&piece.shades[face]) != skin) {
            let area: f32 = members.iter().map(|face| surface.areas[*face as usize]).sum();
            if !(1.5..200.0).contains(&area) {
                continue;
            }
            let mut center = [0.0; 3];
            let mut normal = [0.0; 3];
            for face in &members {
                center = plus(center, surface.centers[*face as usize], surface.areas[*face as usize] / area);
                normal = plus(normal, surface.normals[*face as usize], surface.areas[*face as usize]);
            }
            let away = |face: u32| dot(minus(surface.centers[face as usize], center), minus(surface.centers[face as usize], center)).sqrt();
            let size = 2.0 * members.iter().map(|face| away(*face)).fold(0.0, f32::max);
            if area < size * size * 0.38 {
                continue;
            }
            let face = members.iter().copied().min_by(|a, b| away(*a).total_cmp(&away(*b))).expect("members");
            found.push(Island { area, center, normal: unit(normal), face, size, skin, members });
        }
        let mut used = vec![false; found.len()];
        let mut best = Vec::new();
        for a in 0..found.len() {
            for b in a + 1..found.len() {
                let (p, q) = (&found[a], &found[b]);
                let gap = dot(minus(p.center, q.center), minus(p.center, q.center)).sqrt() / p.size.max(q.size);
                let ratio = p.area.min(q.area) / p.area.max(q.area);
                let level = (p.center[2] - q.center[2]).abs() / (gap * p.size.max(q.size));
                if (1.1..7.0).contains(&gap) && ratio > 0.6 && dot(p.normal, q.normal) > 0.1 && level < 0.35 {
                    best.push((ratio - 0.05 * gap - level, a, b));
                }
            }
        }
        best.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut taken = Vec::new();
        for (_, a, b) in best {
            if !used[a] && !used[b] {
                (used[a], used[b]) = (true, true);
                taken.push((a, b));
            }
        }
        let mut found: Vec<_> = found.into_iter().map(Some).collect();
        pairs.extend(taken.into_iter().filter_map(|(a, b)| found[a].take().zip(found[b].take())));
    }
    pairs.sort_by(|a, b| colorful(piece, &b.0).cmp(&colorful(piece, &a.0)).then(b.0.area.total_cmp(&a.0.area)));
    pairs.truncate(2);
    pairs
}

fn colorful(piece: &Piece, island: &Island) -> usize {
    let mut colors: Vec<u8> = island.members.iter().map(|face| main_shade(&piece.shades[*face as usize])).collect();
    colors.sort_unstable();
    colors.dedup();
    colors.len()
}

struct View {
    center: Point,
    out: Point,
    half: f32,
}

const SIZE: usize = 420;

fn view(piece: &Piece, paint: &Paint, view: &View) -> Vec<[u8; 3]> {
    let surface = &piece.surface;
    let sampler = canvas::Sampler::new(paint);
    let up = unit(minus([0.0, 0.0, 1.0], view.out.map(|value| value * view.out[2])));
    let right = cross(up, view.out);
    let place = |point: Point| {
        let away = minus(point, view.center);
        [(dot(away, right) / view.half + 1.0) * SIZE as f32 / 2.0, (1.0 - dot(away, up) / view.half) * SIZE as f32 / 2.0, dot(away, view.out)]
    };
    let mut depth = vec![f32::MIN; SIZE * SIZE];
    let mut pixels = vec![[255u8; 3]; SIZE * SIZE];
    for face in 0..surface.corners.len() {
        let points = surface.corners[face].map(|vertex| surface.vertices[vertex as usize]);
        let [a, b, c] = points.map(place);
        let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
        let low = |axis: usize| a[axis].min(b[axis]).min(c[axis]).floor().clamp(0.0, SIZE as f32) as usize;
        let high = |axis: usize| (a[axis].max(b[axis]).max(c[axis]).ceil() + 1.0).clamp(0.0, SIZE as f32) as usize;
        for y in low(1)..high(1) {
            for x in low(0)..high(0) {
                let (px, py) = (x as f32, y as f32);
                let u = ((b[0] - px) * (c[1] - py) - (b[1] - py) * (c[0] - px)) / area;
                let v = ((c[0] - px) * (a[1] - py) - (c[1] - py) * (a[0] - px)) / area;
                let w = 1.0 - u - v;
                let near = u * a[2] + v * b[2] + w * c[2];
                if u < -1e-3 || v < -1e-3 || w < -1e-3 || near <= depth[y * SIZE + x] {
                    continue;
                }
                depth[y * SIZE + x] = near;
                let point: Point = std::array::from_fn(|axis| u * points[0][axis] + v * points[1][axis] + w * points[2][axis]);
                let owner = surface.owners[face] as usize;
                let [p, q, r] = piece.mesh.triangles[owner].map(|vertex| piece.mesh.vertices[vertex as usize]);
                let whole = cross(minus(q, p), minus(r, p));
                let share = |a: Point, b: Point| dot(cross(minus(a, point), minus(b, point)), whole) / dot(whole, whole).max(1e-20);
                let shares = [share(q, r), share(r, p), share(p, q)];
                let color = match sampler.color(paint, owner, shares) {
                    0 => piece.own,
                    color => color,
                };
                let look = piece.looks.get(&color).copied().unwrap_or([200, 60, 200]);
                let normal = surface.normals[face];
                let light = 0.45 + 0.55 * (0.7 * dot(normal, view.out) + 0.5 * dot(normal, up) - 0.2 * dot(normal, right)).clamp(0.0, 1.0);
                pixels[y * SIZE + x] = look.map(|value| ((f32::from(value) * 0.9 + 18.0) * light) as u8);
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
    let file = std::io::BufWriter::new(std::fs::File::create(path).expect("picture"));
    let mut encoder = png::Encoder::new(file, (SIZE * looks.len()) as u32, SIZE as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.write_header().expect("header").write_image_data(&pixels).expect("pixels");
}

fn write(piece: &Piece, after: &[Shades], paint: &Paint) -> Paint {
    canvas::write(&piece.surface, after, &piece.shades, paint)
}

fn eyes(piece: &Piece, index: &str, number: usize, a: &Island, b: &Island, folder: &str) -> String {
    let surface = &piece.surface;
    let spot = Spot::new(surface, a.face, surface.centers[a.face as usize], a.size, [0.0, 0.0, 1.0]);
    let started = Instant::now();
    let symmetry = Symmetry::find(surface, None, &spot, a.size);
    let shape = started.elapsed().as_millis();
    let gap = |symmetry: &Option<Symmetry>| {
        let partner = symmetry.as_ref().and_then(|symmetry| symmetry.partner(surface, &spot, a.size));
        partner.map_or(9.99, |partner| dot(minus(partner.center, b.center), minus(partner.center, b.center)).sqrt() / a.size)
    };
    let pair = Pair::find(surface, Some(&piece.shades), a.face, spot.center, a.size, [0.0, 0.0, 1.0]);
    let snapped = pair.map_or(9.99, |pair| dot(minus(pair.second.center, b.center), minus(pair.second.center, b.center)).sqrt() / a.size);
    let gaps = [gap(&symmetry), snapped];
    let middle = plus(a.center.map(|value| value / 2.0), b.center, 0.5);
    let out = unit(plus(a.normal, b.normal, 1.0));
    let half = dot(minus(a.center, b.center), minus(a.center, b.center)).sqrt() / 2.0 + a.size * 1.3;
    let at = View { center: middle, out, half };
    let mut looks = vec![view(piece, &piece.paint, &at)];
    if let Some(pair) = pair {
        let (spot, partner) = (pair.first, pair.second);
        let up = cross(spot.normal, spot.right);
        let extent = |axis: Point| {
            let mut along: Vec<f32> = a.members.iter().map(|face| dot(minus(surface.centers[*face as usize], spot.center), axis)).collect();
            along.sort_by(f32::total_cmp);
            along[along.len() * 99 / 100] - along[along.len() / 100]
        };
        let (width, height) = (extent(spot.right), extent(up));
        let mut sums: BTreeMap<u8, f32> = BTreeMap::new();
        a.members.iter().for_each(|face| *sums.entry(main_shade(&piece.shades[*face as usize])).or_default() += surface.areas[*face as usize] / a.area);
        let light = |color: u8| piece.looks.get(&color).map_or(0.0, |[r, g, b]| f32::from(*r) * 0.3 + f32::from(*g) * 0.59 + f32::from(*b) * 0.11);
        let mut colors: Vec<u8> = piece.looks.keys().copied().collect();
        colors.sort_by(|a, b| light(*a).total_cmp(&light(*b)));
        let (pupil, white) = (colors[0], colors[colors.len() - 1]);
        let iris = sums.iter().filter(|(color, share)| **color != pupil && **color != white && **share > 0.1).max_by(|a, b| a.1.total_cmp(b.1));
        let has_white = sums.get(&white).is_some_and(|share| *share > 0.25);
        let eye = Eye { width, height, white: has_white.then_some(white), iris: iris.map(|iris| *iris.0), pupil, highlight: Some(white) };
        let started = Instant::now();
        let bare = pair.replace(surface, &piece.mesh, &piece.paint, &piece.shades, &[]);
        let layers = eye.layers();
        let done = pair.replace(surface, &piece.mesh, &piece.paint, &piece.shades, &layers);
        let (bare, placed, left) = (bare.paint, done.paint, done.leftovers.len());
        let time = started.elapsed().as_millis();
        looks.push(view(piece, &bare, &at));
        looks.push(view(piece, &placed, &at));
        let red = |color: &&u8| piece.looks.get(*color).map_or(0, |[r, g, b]| 2 * i32::from(*r) - i32::from(*g) - i32::from(*b));
        let blush = *colors.iter().filter(|color| **color != a.skin).max_by_key(red).unwrap_or(&pupil);
        let layer = |outline: Outline, color: u8| vec![Layer { outline, offset: [0.0; 2], turn: 0.0, color, is_mirrored: true }];
        let nearest = |point: Point| {
            let away = |face: usize| dot(minus(surface.centers[face], point), minus(surface.centers[face], point));
            let face = (0..surface.areas.len()).filter(|face| dot(surface.normals[*face], out) > 0.3).min_by(|a, b| away(*a).total_cmp(&away(*b)));
            Spot { right: spot.right, ..Spot::new(surface, face.unwrap_or(0) as u32, surface.centers[face.unwrap_or(0)], a.size, [0.0, 0.0, 1.0]) }
        };
        let apart = dot(minus(a.center, b.center), minus(a.center, b.center)).sqrt();
        let mut faced = placed.clone();
        for (one, side) in [(&spot, 1.0f32), (&partner, 1.0)] {
            let cheek = nearest(plus(plus(one.center, up, -0.55 * apart), minus(one.center, middle), 0.25 * side));
            faced = cheek.place(surface, &piece.mesh, &faced, &layer(Outline::Ellipse { width: 0.35 * apart, height: 0.25 * apart }, blush), false);
        }
        let mouth = nearest(plus(middle, up, -0.75 * apart));
        faced = mouth.place(surface, &piece.mesh, &faced, &layer(Outline::Arc { width: 0.6 * apart, bow: 0.15 * apart, thickness: 0.07 * apart }, pupil), false);
        looks.push(view(piece, &faced, &View { center: plus(middle, up, -0.35 * apart), ..at }));
        let now = canvas::read(surface, &placed);
        let mut both = [0.0f32; 2];
        let mut any = [0.0f32; 2];
        for (face, new) in now.iter().enumerate() {
            let place = surface.centers[face];
            for (which, island) in [a, b].into_iter().enumerate() {
                if dot(minus(place, island.center), minus(place, island.center)).sqrt() < island.size {
                    let new = if new[0] == 0 { piece.own } else { new[0] } != a.skin;
                    let old = main_shade(&piece.shades[face]) != a.skin;
                    both[which] += if new && old { surface.areas[face] } else { 0.0 };
                    any[which] += if new || old { surface.areas[face] } else { 0.0 };
                }
            }
        }
        save(&format!("{folder}/{index}-{number}.png"), &looks);
        return format!(
            "{index}-{number} size {:.1} score {:.2} gap {:.2} {:.2} overlap {:.2} {:.2} ms {shape} {time} left {left}",
            a.size,
            symmetry.map_or(0.0, |symmetry| symmetry.score),
            gaps[0],
            gaps[1],
            both[0] / any[0],
            both[1] / any[1]
        );
    }
    save(&format!("{folder}/{index}-{number}.png"), &looks);
    format!("{index}-{number} size {:.1} no partner gap {:.2} {:.2}", a.size, gaps[0], gaps[1])
}

fn tidy(piece: &Piece, index: &str, folder: &str) -> String {
    let surface = &piece.surface;
    let started = Instant::now();
    let done = clean(surface, &piece.shades, &Cleanup::default());
    let time = started.elapsed().as_millis();
    let border = |shades: &[Shades]| {
        let mut total = 0.0;
        for face in 0..shades.len() {
            for link in surface.links(face).iter().filter(|link| main_shade(&shades[link.other as usize]) != main_shade(&shades[face])) {
                total += link.length / 2.0;
            }
        }
        total
    };
    let changed: f32 = (0..done.shades.len())
        .map(|face| (0..4).filter(|at| done.shades[face][*at] != piece.shades[face][*at]).count() as f32 / 4.0 * surface.areas[face])
        .sum();
    let paint = write(piece, &done.shades, &piece.paint);
    let (mut low, mut high) = ([f32::MAX; 3], [f32::MIN; 3]);
    for center in &surface.centers {
        for axis in 0..3 {
            low[axis] = low[axis].min(center[axis]);
            high[axis] = high[axis].max(center[axis]);
        }
    }
    let middle: Point = std::array::from_fn(|axis| (low[axis] + high[axis]) / 2.0);
    let whole = (0..3).map(|axis| high[axis] - low[axis]).fold(0.0, f32::max) * 0.55;
    let face = done.specks.first().map_or(middle, |speck| speck.center);
    let busiest = done.specks.iter().max_by_key(|a| done.specks.iter().filter(|b| dot(minus(a.center, b.center), minus(a.center, b.center)) < whole * whole * 0.06).count());
    let near = busiest.map_or((face, [0.0, -1.0, 0.0]), |speck| (speck.center, unit(plus(surface.normals[speck.face as usize], [0.0, -0.4, 0.2], 1.0))));
    let views = [View { center: middle, out: unit([0.35, -0.9, 0.25]), half: whole }, View { center: near.0, out: near.1, half: whole * 0.25 }, View { center: [middle[0], low[1], middle[2] + whole * 0.35], out: unit([0.0, -1.0, 0.0]), half: whole * 0.4 }];
    let looks: Vec<_> = views.iter().flat_map(|at| [view(piece, &piece.paint, at), view(piece, &paint, at)]).collect();
    save(&format!("{folder}/{index}.png"), &looks);
    let total: f32 = surface.areas.iter().sum();
    format!(
        "{index} specks {} doubtful {} thin {} border {:.0} -> {:.0} changed {:.2}% ms {time}",
        done.specks.len(),
        done.doubtful.len(),
        done.thin.len(),
        border(&piece.shades),
        border(&done.shades),
        100.0 * changed / total
    )
}

fn main() {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let list = std::fs::read_to_string(&arguments[0]).expect("list");
    let files: Vec<(&str, &str)> = list.lines().filter_map(|line| line.split_once('\t')).collect();
    let next = AtomicUsize::new(0);
    let print = Mutex::new(());
    std::thread::scope(|scope| {
        for _ in 0..arguments[2].parse().expect("threads") {
            scope.spawn(|| {
                while let Some((index, path)) = files.get(next.fetch_add(1, Ordering::Relaxed)) {
                    let Some(piece) = load(path) else { continue };
                    let lines = if arguments[3] == "eyes" {
                        let pairs = candidates(&piece);
                        pairs.iter().enumerate().map(|(number, (a, b))| eyes(&piece, index, number, a, b, &arguments[1])).collect()
                    } else {
                        vec![tidy(&piece, index, &arguments[1])]
                    };
                    let _guard = print.lock().expect("lock");
                    lines.iter().for_each(|line| println!("{line}"));
                }
            });
        }
    });
}
