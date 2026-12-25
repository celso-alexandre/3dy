use std::collections::{BTreeMap, BTreeSet};

use slicer_model::{Color, PaletteSlot, SlotIndex};

fn perceived(color: Color) -> [f64; 3] {
    let [red, green, blue] = [color.red, color.green, color.blue].map(|channel| {
        let share = f64::from(channel) / 255.0;
        if share <= 0.040_45 { share / 12.92 } else { ((share + 0.055) / 1.055).powf(2.4) }
    });
    let long = (0.412_221_470_8 * red + 0.536_332_536_3 * green + 0.051_445_994_5 * blue).cbrt();
    let medium = (0.211_903_498_2 * red + 0.680_699_545_1 * green + 0.107_396_956_6 * blue).cbrt();
    let short = (0.088_302_461_9 * red + 0.281_718_837_6 * green + 0.629_978_700_5 * blue).cbrt();
    [
        0.210_454_255_3 * long + 0.793_617_785 * medium - 0.004_072_046_8 * short,
        1.977_998_495_1 * long - 2.428_592_205 * medium + 0.450_593_709_9 * short,
        0.025_904_037_1 * long + 0.782_771_766_2 * medium - 0.808_675_766 * short,
    ]
}

fn distance(first: Color, second: Color) -> i64 {
    const HUE_WEIGHT: f64 = 3.0;
    let ([light, green_red, blue_yellow], other) = (perceived(first), perceived(second));
    let hue = (green_red - other[1]).powi(2) + (blue_yellow - other[2]).powi(2);
    let alpha = (f64::from(first.alpha) - f64::from(second.alpha)) / 255.0;
    (((light - other[0]).powi(2) + HUE_WEIGHT * hue + alpha.powi(2)) * 1e12) as i64
}

pub(crate) fn suggest_merges(
    palette: &[PaletteSlot],
    used: &BTreeSet<SlotIndex>,
    places: usize,
) -> BTreeMap<SlotIndex, SlotIndex> {
    let mut remaining: Vec<(SlotIndex, Color)> =
        used.iter().filter_map(|slot| palette.get(usize::from(slot.0)).map(|entry| (*slot, entry.color))).collect();
    let mut into = BTreeMap::new();
    while remaining.len() > places.max(1) {
        let pairs =
            (0..remaining.len()).flat_map(|first| (first + 1..remaining.len()).map(move |second| (first, second)));
        let Some((first, second)) =
            pairs.min_by_key(|(first, second)| distance(remaining[*first].1, remaining[*second].1))
        else {
            break;
        };
        let (kept, removed) = (remaining[first].0, remaining.remove(second).0);
        into.values_mut().filter(|target| **target == removed).for_each(|target| *target = kept);
        into.insert(removed, kept);
    }
    into
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merging_keeps_skin_apart_from_pink() {
        let color = |value: u32| {
            let [_, red, green, blue] = value.to_be_bytes();
            Color { red, green, blue, alpha: 255 }
        };
        let [light_pink, pink, brown, black, skin] = [0xF1A6BE, 0xE07A9E, 0x8A5832, 0x1A1A1A, 0xECBDA2].map(color);
        assert!(distance(light_pink, pink) < distance(light_pink, skin));
        assert!(distance(light_pink, pink) < distance(pink, skin));
        assert!(distance(brown, black) > distance(light_pink, skin));
        let [red, dark_red, blue] = [0xD02020, 0xB01818, 0x2050D0].map(color);
        assert!(distance(red, dark_red) < distance(red, blue));
    }
}
