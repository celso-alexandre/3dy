use slicer_model::{Color, PaletteSlot, PlateSettings};

use crate::settings::{Profiles, effective_value, first, is_on};

pub const NOZZLE_VOLUME: f64 = 79.0;
pub const MAXIMUM_VOLUME: u32 = 900;
const INTO_SUPPORT: u32 = 230;
const LEAST_FROM_SUPPORT: u32 = 700;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PurgeFilament {
    pub color: Option<Color>,
    pub is_support: bool,
}

pub fn volume(from: PurgeFilament, to: PurgeFilament, nozzle_volume: f64) -> u32 {
    if to.is_support {
        return INTO_SUPPORT;
    }
    let volume = between_colors(from.color, to.color, nozzle_volume);
    if from.is_support { volume.max(LEAST_FROM_SUPPORT) } else { volume }
}

pub fn table(filaments: &[PurgeFilament], nozzle_volume: f64) -> Vec<Vec<u32>> {
    let row = |from: usize| {
        (0..filaments.len())
            .map(|to| if from == to { 0 } else { volume(filaments[from], filaments[to], nozzle_volume) })
            .collect()
    };
    (0..filaments.len()).map(row).collect()
}

pub fn purge_filament(slot: &PaletteSlot, profiles: &Profiles) -> PurgeFilament {
    let is_support =
        effective_value(&slot.filament, profiles, "filament_is_support").is_some_and(|value| is_on(first(value)));
    PurgeFilament { color: Some(slot.color), is_support }
}

pub(crate) fn nozzle_volume(settings: &PlateSettings, profiles: &Profiles) -> f64 {
    effective_value(&settings.printer, profiles, "nozzle_volume")
        .and_then(|value| first(value).parse().ok())
        .filter(|volume: &f64| *volume > 0.0)
        .unwrap_or(NOZZLE_VOLUME)
}

pub fn fill_blank_purge(settings: &mut PlateSettings, profiles: &Profiles) -> usize {
    let count = settings.palette.len();
    if count == 0 {
        settings.purge.volumes.clear();
        return 0;
    }
    let filaments: Vec<_> = settings.palette.iter().map(|slot| purge_filament(slot, profiles)).collect();
    let nozzle_volume = nozzle_volume(settings, profiles);
    let multiplier = settings.purge.multiplier.trim().parse().unwrap_or(1.0);
    let rows = settings.purge.volumes.len().next_multiple_of(count).max(count);
    settings.purge.volumes.resize(rows, Vec::new());
    let mut filled = 0;
    for (index, row) in settings.purge.volumes.iter_mut().enumerate() {
        let from = index % count;
        row.resize(count, String::new());
        for (to, cell) in row.iter_mut().enumerate() {
            if cell.trim().is_empty() {
                filled += 1;
                *cell = if from == to {
                    "0".into()
                } else {
                    stored(volume(filaments[from], filaments[to], nozzle_volume), multiplier)
                };
            }
        }
    }
    filled
}

pub(crate) fn stored(volume: u32, multiplier: f64) -> String {
    if multiplier > 0.0 && multiplier < 1.0 {
        ((f64::from(volume) / multiplier - 1e-9).ceil() as u64).to_string()
    } else {
        volume.to_string()
    }
}

fn between_colors(from: Option<Color>, to: Option<Color>, nozzle_volume: f64) -> u32 {
    let (Some(from), Some(to)) = (from, to) else { return MAXIMUM_VOLUME };
    let (from, to) = (channels(from), channels(to));
    let (from_hue, from_saturation, from_value) = hue_saturation_value(from);
    let (to_hue, to_saturation, to_value) = hue_saturation_value(to);
    let radians = |degrees: f32| f64::from(degrees) / 180.0 * std::f64::consts::PI;
    let across = radians(from_hue).cos() as f32 * from_saturation * from_value
        - radians(to_hue).cos() as f32 * to_saturation * to_value;
    let along = radians(from_hue).sin() as f32 * from_saturation * from_value
        - radians(to_hue).sin() as f32 * to_saturation * to_value;
    let mut distance = (f64::from(across * across + along * along).sqrt() as f32).min(1.2);
    let (from_light, to_light) = (luminance(from), luminance(to));
    let light = if to_light >= from_light {
        f64::from(to_light - from_light).powf(0.7) as f32 * 560.0
    } else {
        distance = distance.min(0.67 * to_value + 0.33 * from_value);
        (from_light - to_light) * 80.0
    };
    let hue = 230.0 * distance;
    let angle = radians(120.0).cos() as f32;
    let volume = f64::from(hue * hue + light * light - 2.0 * hue * light * angle).sqrt() as f32;
    let nozzle_volume = if nozzle_volume > 0.0 && nozzle_volume < 1e4 { nozzle_volume } else { NOZZLE_VOLUME };
    (volume.max(60.0) as u32 + nozzle_volume as u32).min(MAXIMUM_VOLUME)
}

fn channels(color: Color) -> [f32; 3] {
    if color.alpha == 0 {
        return [1.0; 3];
    }
    [color.red, color.green, color.blue].map(|channel| f32::from(channel) / 255.0)
}

fn hue_saturation_value([red, green, blue]: [f32; 3]) -> (f32, f32, f32) {
    let maximum = red.max(green).max(blue);
    let range = maximum - red.min(green).min(blue);
    let hue = if range == 0.0 {
        0.0
    } else if maximum == red {
        let hue = 60.0 * (((green - blue) / range) % 6.0);
        if hue < 0.0 { hue + 360.0 } else { hue }
    } else if maximum == green {
        60.0 * ((blue - red) / range + 2.0)
    } else {
        60.0 * ((red - green) / range + 4.0)
    };
    let saturation = if maximum == 0.0 { 0.0 } else { range / maximum };
    (hue, saturation, maximum)
}

fn luminance([red, green, blue]: [f32; 3]) -> f32 {
    red * 0.3 + green * 0.59 + blue * 0.11
}

#[cfg(test)]
mod tests {
    use slicer_model::{ProfileId, ProfileUse, Purge, Settings};

    use super::*;
    use crate::settings::parse_color;

    const GOLDEN: &str = include_str!("purge_golden.txt");
    const COLORS: [&str; 13] = [
        "#FFFFFF", "#000000", "#D4A840", "#B02A2A", "#5A3A22", "#F2C9A0", "#0000FF", "#00FF00", "#FF0000", "#808080",
        "#12345600", "#00AE42FF", "bad",
    ];

    #[test]
    fn matches_the_tables_of_the_shop_tool() {
        let blocks: Vec<&str> = GOLDEN.trim().split("\n\n").collect();
        assert_eq!(blocks.len(), 3);
        for (block, (supports, nozzle)) in blocks.iter().zip([(vec![], 79.0), (vec![1, 4], 79.0), (vec![], 107.0)]) {
            let filaments: Vec<_> = COLORS
                .iter()
                .enumerate()
                .map(|(index, color)| PurgeFilament { color: parse_color(color), is_support: supports.contains(&index) })
                .collect();
            let expected: Vec<Vec<u32>> =
                block.lines().map(|line| line.split_whitespace().map(|cell| cell.parse().unwrap()).collect()).collect();
            assert_eq!(table(&filaments, nozzle), expected);
        }
    }

    #[test]
    fn only_blank_cells_are_filled() {
        let used = || ProfileUse { profile: ProfileId("p".into()), changes: Settings::new() };
        let slot = |text: &str| PaletteSlot {
            color: parse_color(text).unwrap(),
            name: String::new(),
            feeder_place: None,
            filament: used(),
        };
        let blank = String::new;
        let mut settings = PlateSettings {
            printer: used(),
            process: used(),
            plate_type: String::new(),
            palette: vec![slot("#FFFFFF"), slot("#000000"), slot("#D4A840")],
            purge: Purge {
                multiplier: "1".into(),
                volumes: vec![vec!["0".into(), "55".into(), blank()], vec![blank(), blank(), "7".into()]],
                into_infill: false,
                into_objects: false,
                into_support: true,
            },
        };
        assert_eq!(fill_blank_purge(&mut settings, &Profiles::new()), 6);
        assert_eq!(settings.purge.volumes, [["0", "55", "227"], ["639", "0", "7"], ["425", "179", "0"]]);
        assert_eq!(fill_blank_purge(&mut settings, &Profiles::new()), 0);
    }

    #[test]
    fn a_multiplier_below_one_never_reduces_the_purge() {
        assert_eq!(stored(630, 0.7), "900");
        assert_eq!(stored(500, 1.0), "500");
        assert_eq!(stored(500, 0.0), "500");
        assert_eq!(stored(500, f64::NAN), "500");
    }
}
