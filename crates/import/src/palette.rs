use crate::raw::{Raw, Rgb};

pub(crate) type Lab = [f64; 3];

pub(crate) const GROUPS: usize = 12;
const ROUNDS: usize = 25;
const MOST_SAMPLES: usize = 60_000;
const LEAST_SHARE: f64 = 0.002;
const ALIKE: f64 = 7.0;
const LEAST_PLAIN: f64 = 0.2;
const MIXED: f64 = 14.0;
const PLAIN_CHROMA: f64 = 8.0;
const BLACK: f64 = 9.0;
const WHITE: f64 = 46.0;
const SPOT: f64 = 0.012;
const INK_SHARE: f64 = 0.03;
const DARK: f64 = 16.0;
const INK_CHROMA: f64 = 14.0;
const EYES: f64 = 0.45;
const SHADES: f64 = 15.0;

pub(crate) fn lab(color: Rgb) -> Lab {
    let linear = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 { value / 12.92 } else { ((value + 0.055) / 1.055).powf(2.4) }
    };
    let [r, g, b] = color.map(linear);
    let curve = |value: f64| if value > 0.008856 { value.cbrt() } else { 7.787 * value + 16.0 / 116.0 };
    let x = curve((0.4124 * r + 0.3576 * g + 0.1805 * b) / 0.95047);
    let y = curve(0.2126 * r + 0.7152 * g + 0.0722 * b);
    let z = curve((0.0193 * r + 0.1192 * g + 0.9505 * b) / 1.08883);
    [0.5 * (116.0 * y - 16.0), 500.0 * (x - y), 200.0 * (y - z)]
}

pub(crate) fn from_lab(color: Lab) -> Rgb {
    let y = (2.0 * color[0] + 16.0) / 116.0;
    let (x, z) = (y + color[1] / 500.0, y - color[2] / 200.0);
    let inverse = |value: f64| if value.powi(3) > 0.008856 { value.powi(3) } else { (value - 16.0 / 116.0) / 7.787 };
    let (x, y, z) = (inverse(x) * 0.95047, inverse(y), inverse(z) * 1.08883);
    let linear = [3.2406 * x - 1.5372 * y - 0.4986 * z, -0.9689 * x + 1.8758 * y + 0.0415 * z, 0.0557 * x - 0.2040 * y + 1.0570 * z];
    linear.map(|value| {
        let value = if value <= 0.0031308 { value * 12.92 } else { 1.055 * value.powf(1.0 / 2.4) - 0.055 };
        (value * 255.0).round().clamp(0.0, 255.0) as u8
    })
}

pub(crate) fn apart(a: Lab, b: Lab) -> f64 {
    (0..3).map(|axis| (a[axis] - b[axis]).powi(2)).sum()
}

pub(crate) fn nearest(color: Lab, groups: &[Lab]) -> usize {
    (0..groups.len()).min_by(|a, b| apart(color, groups[*a]).total_cmp(&apart(color, groups[*b]))).unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct Palette {
    pub colors: Vec<Rgb>,
    pub is_exact: bool,
    pub found: usize,
    labs: Vec<Lab>,
}

impl Palette {
    pub fn index(&self, color: Rgb) -> u8 {
        nearest(lab(color), &self.labs) as u8
    }

    fn new(colors: Vec<Rgb>, is_exact: bool, found: usize) -> Self {
        let labs = colors.iter().map(|color| lab(*color)).collect();
        Self { colors, is_exact, found, labs }
    }
}

fn exact(raw: &Raw, areas: &[f64], most: usize) -> Option<Vec<Rgb>> {
    if raw.textured.iter().any(|textured| textured.picture.is_some()) {
        return None;
    }
    let mut known: Vec<(Rgb, f64)> = Vec::new();
    for (corners, area) in raw.colors.iter().zip(areas) {
        for color in corners {
            if let Some((_, sum)) = known.iter_mut().find(|(known, _)| known == color) {
                *sum += area / 3.0;
            } else if known.len() < most {
                known.push((*color, area / 3.0));
            } else {
                return None;
            }
        }
    }
    known.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    Some(known.into_iter().map(|(color, _)| color).collect())
}

pub fn find(raw: &Raw, most: usize, is_figure: bool) -> Palette {
    let most = most.max(1);
    let areas: Vec<f64> = (0..raw.triangles.len()).map(|triangle| crate::vector::length(crate::vector::area_vector(raw.corners(triangle)))).collect();
    if let Some(colors) = exact(raw, &areas, most) {
        let found = colors.len();
        return Palette::new(colors, true, found);
    }
    let total: f64 = areas.iter().sum();
    let step = total / MOST_SAMPLES as f64;
    let mut samples: Vec<(Lab, f64)> = Vec::new();
    let mut edges: Vec<bool> = Vec::new();
    let mut waiting = 0.0;
    for (triangle, area) in areas.iter().enumerate() {
        waiting += area;
        let count = (waiting / step) as usize;
        for _ in 0..count {
            let [a, b] = [0.754_877_666, 0.569_840_291].map(|part: f64| (part * samples.len() as f64).fract() as f32);
            let shares = if a + b > 1.0 { [1.0 - a, 1.0 - b, a + b - 1.0] } else { [a, b, 1.0 - a - b] };
            samples.push((lab(raw.color(triangle, shares)), waiting / count as f64));
            edges.push(raw.is_edge(triangle, shares));
        }
        if count > 0 {
            waiting = 0.0;
        }
    }
    if samples.is_empty() {
        return Palette::new(vec![[255; 3]], true, 1);
    }
    let plain: Vec<(Lab, f64)> = samples.iter().zip(&edges).filter(|(_, is_edge)| !**is_edge).map(|(sample, _)| *sample).collect();
    if plain.len() < samples.len() && plain.len() as f64 > LEAST_PLAIN * samples.len() as f64 {
        let (known, _) = group(&plain, GROUPS);
        let is_mixed = |color: Lab| (0..known.len()).flat_map(|a| (a..known.len()).map(move |b| (a, b))).any(|(a, b)| to_mix(color, known[a].0, known[b].0) < MIXED * MIXED);
        let mut place = 0;
        samples.retain(|(color, _)| {
            place += 1;
            !edges[place - 1] || !is_mixed(*color)
        });
    }
    let (mut groups, found) = if is_figure { figure(&samples, most) } else { group(&samples, most) };
    groups.sort_by(|a, b| b.1.total_cmp(&a.1));
    Palette::new(groups.into_iter().map(|(color, _)| from_lab(color)).collect(), false, found)
}

fn seen_apart(a: Lab, b: Lab) -> f64 {
    ((2.0 * (a[0] - b[0])).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn figure(samples: &[(Lab, f64)], most: usize) -> (Vec<(Lab, f64)>, usize) {
    let (groups, found) = group(samples, GROUPS);
    let whole: f64 = groups.iter().map(|(_, share)| share).sum();
    let mut groups: Vec<(Lab, f64)> = groups.into_iter().filter(|(_, share)| *share >= LEAST_SHARE / 2.0 * whole).collect();
    loop {
        let pairs = (0..groups.len()).flat_map(|a| (a + 1..groups.len()).map(move |b| (a, b)));
        let Some((a, b)) = pairs.min_by(|x, y| seen_apart(groups[x.0].0, groups[x.1].0).total_cmp(&seen_apart(groups[y.0].0, groups[y.1].0))).filter(|(a, b)| seen_apart(groups[*a].0, groups[*b].0) < SHADES) else { break };
        let (second, first) = (groups.remove(b), groups[a]);
        groups[a] = (if second.1 > first.1 { second.0 } else { first.0 }, first.1 + second.1);
    }
    if groups.len() <= most {
        return (groups, found);
    }
    let is_ink = |color: Lab| color[0] < DARK && color[1].hypot(color[2]) < INK_CHROMA;
    let weights: Vec<f64> = groups.iter().map(|(color, share)| (share / whole).sqrt().max(if is_ink(*color) { EYES } else { 0.0 })).collect();
    let away: Vec<Vec<f64>> = groups.iter().map(|(a, _)| groups.iter().map(|(b, _)| seen_apart(*a, *b)).collect()).collect();
    let loss = |kept: u32| -> f64 { (0..groups.len()).map(|own| weights[own] * (0..groups.len()).filter(|other| kept >> other & 1 == 1).map(|other| away[own][other]).fold(f64::INFINITY, f64::min)).sum() };
    let choices = (0..1_u32 << groups.len()).filter(|kept| kept.count_ones() as usize == most);
    let best = choices.min_by(|a, b| loss(*a).total_cmp(&loss(*b))).unwrap_or(1);
    let mut kept: Vec<(Lab, f64)> = (0..groups.len()).filter(|own| best >> own & 1 == 1).map(|own| (groups[own].0, 0.0)).collect();
    let colors: Vec<Lab> = kept.iter().map(|(color, _)| *color).collect();
    groups.iter().for_each(|(color, share)| kept[nearest(*color, &colors)].1 += share);
    (kept, found)
}

fn to_mix(color: Lab, a: Lab, b: Lab) -> f64 {
    let along: Lab = std::array::from_fn(|axis| b[axis] - a[axis]);
    let length: f64 = along.iter().map(|value| value * value).sum();
    let share = if length > 0.0 { ((0..3).map(|axis| (color[axis] - a[axis]) * along[axis]).sum::<f64>() / length).clamp(0.0, 1.0) } else { 0.0 };
    apart(color, std::array::from_fn(|axis| a[axis] + along[axis] * share))
}

fn weight((color, share): (Lab, f64), whole: f64) -> f64 {
    let is_ink = color[1].hypot(color[2]) < PLAIN_CHROMA && !(BLACK..=WHITE).contains(&color[0]);
    let share = share / whole.max(1e-12);
    if is_ink { share.max(INK_SHARE) } else { share }
}

pub(crate) fn group(samples: &[(Lab, f64)], most: usize) -> (Vec<(Lab, f64)>, usize) {
    let mut groups = vec![samples[samples.len() / 2].0];
    let mut away = vec![f64::INFINITY; samples.len()];
    while groups.len() < GROUPS.min(samples.len()) {
        let newest = groups[groups.len() - 1];
        away.iter_mut().zip(samples).for_each(|(away, (color, _))| *away = away.min(apart(*color, newest)));
        let farthest = (0..samples.len()).max_by(|a, b| away[*a].total_cmp(&away[*b]).then(b.cmp(a))).unwrap_or(0);
        if away[farthest] < 1.0 {
            break;
        }
        groups.push(samples[farthest].0);
    }
    let mut shares = vec![0.0; groups.len()];
    for _ in 0..ROUNDS {
        let mut sums = vec![([0.0; 3], 0.0); groups.len()];
        for (color, weight) in samples {
            let sum = &mut sums[nearest(*color, &groups)];
            (0..3).for_each(|axis| sum.0[axis] += color[axis] * weight);
            sum.1 += weight;
        }
        for ((group, share), (sum, weight)) in groups.iter_mut().zip(&mut shares).zip(sums) {
            *share = weight;
            if weight > 0.0 {
                *group = sum.map(|value| value / weight);
            }
        }
    }
    let mut groups: Vec<(Lab, f64)> = groups.into_iter().zip(shares).filter(|(_, share)| *share > 0.0).collect();
    let found = groups.len();
    let whole: f64 = groups.iter().map(|(_, share)| share).sum();
    if groups.len() > most {
        groups.sort_by(|a, b| b.1.total_cmp(&a.1));
        while groups.len() > most && groups[groups.len() - 1].1 < LEAST_SHARE * whole {
            groups.pop();
        }
    }
    let cost = |a: (Lab, f64), b: (Lab, f64)| (weight(a, whole) * weight(b, whole) / (weight(a, whole) + weight(b, whole))).sqrt() * apart(a.0, b.0);
    while groups.len() > 1 {
        let pairs = || (0..groups.len()).flat_map(|a| (a + 1..groups.len()).map(move |b| (a, b)));
        let least = |cost: &dyn Fn((Lab, f64), (Lab, f64)) -> f64| pairs().min_by(|x, y| cost(groups[x.0], groups[x.1]).total_cmp(&cost(groups[y.0], groups[y.1])));
        let alike = least(&|a, b| apart(a.0, b.0)).filter(|(a, b)| apart(groups[*a].0, groups[*b].0) <= ALIKE * ALIKE);
        let spot = (0..groups.len()).filter(|at| groups.len() > most && weight(groups[*at], whole) < SPOT).min_by(|a, b| groups[*a].1.total_cmp(&groups[*b].1));
        let joined = spot.and_then(|at| pairs().filter(|(a, b)| *a == at || *b == at).min_by(|x, y| apart(groups[x.0].0, groups[x.1].0).total_cmp(&apart(groups[y.0].0, groups[y.1].0))));
        let Some((a, b)) = alike.or(joined).or_else(|| least(&cost).filter(|_| groups.len() > most)) else { break };
        let (second, first) = (groups.remove(b), groups[a]);
        let larger = if weight(second, whole) > weight(first, whole) { second } else { first };
        groups[a] = (larger.0, first.1 + second.1);
    }
    for (color, _) in &mut groups {
        let real = samples.iter().min_by(|a, b| apart(a.0, *color).total_cmp(&apart(b.0, *color)));
        *color = real.map_or(*color, |(real, _)| *real);
    }
    (groups, found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_survive_the_way_there_and_back() {
        for color in [[0, 0, 0], [255, 255, 255], [212, 168, 64], [43, 61, 122], [237, 189, 163]] {
            let back = from_lab(lab(color));
            assert!((0..3).all(|axis| back[axis].abs_diff(color[axis]) <= 1), "{color:?} {back:?}");
        }
    }

    fn shaded(colors: &[(Rgb, usize)]) -> Raw {
        let mut raw = Raw::default();
        for (color, count) in colors {
            for index in 0..*count {
                let start = raw.points.len() as u32;
                raw.points.extend([[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]);
                raw.triangles.push([start, start + 1, start + 2]);
                let shade = |value: u8| value.saturating_add((index % 13) as u8);
                raw.colors.push([color.map(shade); 3]);
            }
        }
        raw
    }

    #[test]
    fn shades_become_few_colors_and_a_small_one_survives() {
        let raw = shaded(&[([230, 180, 150], 3000), ([40, 60, 120], 2000), ([90, 55, 30], 900), ([10, 10, 12], 40)]);
        let palette = find(&raw, 4, false);
        assert_eq!((palette.colors.len(), palette.is_exact), (4, false));
        assert!(palette.colors.iter().any(|color| color.iter().all(|value| *value < 40)));
        assert_eq!(find(&raw, 2, false).colors.len(), 2);
        let two = find(&shaded(&[([230, 180, 150], 3000), ([40, 60, 120], 2000)]), 7, false);
        assert_eq!(two.colors.len(), 2, "{:?}", two.colors);
    }

    #[test]
    fn large_areas_win_over_small_spots_and_ink_stays() {
        let house = [([190, 40, 35], 3000), ([95, 140, 60], 2500), ([222, 196, 150], 2500), ([110, 75, 50], 1200), ([40, 70, 190], 40), ([130, 50, 160], 40)];
        let has = |palette: &Palette, wanted: Rgb| palette.colors.iter().any(|color| (0..3).all(|axis| color[axis].abs_diff(wanted[axis]) < 16));
        let palette = find(&shaded(&house), 4, false);
        assert!(house[..4].iter().all(|(color, _)| has(&palette, *color)), "{:?}", palette.colors);
        let owl = [([150, 95, 50], 3000), ([225, 195, 150], 2000), ([175, 125, 80], 1500), ([230, 150, 40], 300), ([10, 10, 11], 60)];
        let raw = shaded(&owl);
        let palette = find(&raw, 4, false);
        assert!([0, 1, 3, 4].into_iter().all(|at| has(&palette, owl[at].0)), "{:?}", palette.colors);
        assert!(palette.colors.iter().all(|color| raw.colors.iter().any(|corners| corners[0].iter().zip(color).all(|(a, b)| a.abs_diff(*b) <= 1))));
    }

    #[test]
    fn a_figure_keeps_its_black_eyes_when_the_places_are_few() {
        let owl = [([151, 114, 88], 6000), ([218, 193, 158], 1000), ([203, 82, 85], 800), ([230, 153, 68], 160), ([240, 170, 90], 160), ([215, 135, 55], 80), ([225, 222, 220], 400), ([61, 61, 62], 60)];
        let palette = find(&shaded(&owl), 4, true);
        let has = |wanted: Rgb| palette.colors.iter().any(|color| (0..3).all(|axis| color[axis].abs_diff(wanted[axis]) < 20));
        assert!([0, 1, 2, 7].into_iter().all(|at| has(owl[at].0)), "{:?}", palette.colors);
        let owl = [([151, 114, 88], 6000), ([218, 193, 158], 1200), ([203, 82, 85], 800), ([230, 153, 68], 400), ([225, 222, 220], 400), ([45, 45, 46], 60)];
        let palette = find(&shaded(&owl), 4, true);
        let has = |wanted: Rgb| palette.colors.iter().any(|color| (0..3).all(|axis| color[axis].abs_diff(wanted[axis]) < 20));
        assert!([0, 1, 2, 5].into_iter().all(|at| has(owl[at].0)), "{:?}", palette.colors);
        assert_eq!(find(&shaded(&owl), 7, true).colors.len(), 6);
    }

    #[test]
    fn a_few_plain_colors_are_kept_exactly() {
        let mut raw = shaded(&[([1, 2, 3], 5), ([200, 100, 50], 9)]);
        raw.colors.iter_mut().for_each(|colors| *colors = [if colors[0][0] < 100 { [1, 2, 3] } else { [200, 100, 50] }; 3]);
        let palette = find(&raw, 4, false);
        assert_eq!((palette.colors.clone(), palette.is_exact), (vec![[200, 100, 50], [1, 2, 3]], true));
        assert_eq!(palette.index([1, 2, 3]), 1);
    }
}
