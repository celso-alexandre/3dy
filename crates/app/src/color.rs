use crate::text::text;

pub use slicer_view::Rgb;

pub const FILAMENTS: [(&str, Rgb); 36] = [
    ("color.white", [255, 255, 255]),
    ("color.ivory", [240, 232, 212]),
    ("color.beige", [214, 192, 156]),
    ("color.light_skin", [244, 214, 190]),
    ("color.skin", [234, 188, 160]),
    ("color.tan_skin", [186, 124, 88]),
    ("color.caramel", [196, 138, 74]),
    ("color.chestnut", [138, 88, 50]),
    ("color.brown", [96, 58, 36]),
    ("color.coffee", [70, 40, 24]),
    ("color.black", [32, 32, 32]),
    ("color.dark_gray", [82, 84, 86]),
    ("color.gray", [138, 140, 142]),
    ("color.light_gray", [192, 194, 196]),
    ("color.light_yellow", [250, 236, 140]),
    ("color.yellow", [250, 208, 40]),
    ("color.mustard", [206, 158, 40]),
    ("color.orange", [240, 122, 32]),
    ("color.coral", [240, 120, 104]),
    ("color.red", [208, 32, 38]),
    ("color.wine", [112, 24, 44]),
    ("color.light_pink", [246, 180, 200]),
    ("color.pink", [236, 130, 168]),
    ("color.strong_pink", [218, 72, 128]),
    ("color.lilac", [190, 162, 218]),
    ("color.purple", [112, 62, 156]),
    ("color.light_blue", [142, 194, 236]),
    ("color.blue", [46, 116, 214]),
    ("color.dark_blue", [32, 52, 124]),
    ("color.navy", [24, 32, 58]),
    ("color.turquoise", [40, 176, 184]),
    ("color.aqua", [160, 220, 204]),
    ("color.light_green", [150, 208, 96]),
    ("color.green", [46, 148, 70]),
    ("color.dark_green", [28, 84, 50]),
    ("color.olive", [122, 122, 60]),
];

const OTHER_NAMES: [(&str, Rgb); 1] = [("color.light_olive", [182, 182, 107])];

fn oklab(color: Rgb) -> [f32; 3] {
    let [r, g, b] = color.map(|c| {
        let c = c as f32 / 255.0;
        if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
    });
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

fn distance(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (oklab(a), oklab(b));
    let lightness = a[0] - b[0];
    lightness * lightness + 4.0 * ((a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2))
}

pub fn name(color: Rgb) -> &'static str {
    text(key(color))
}

fn key(color: Rgb) -> &'static str {
    FILAMENTS.iter().chain(&OTHER_NAMES).min_by(|a, b| distance(a.1, color).total_cmp(&distance(b.1, color))).map_or("", |f| f.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_filaments_get_everyday_names() {
        for (color, expected) in [
            ([0xF4, 0xA9, 0xC0], "color.light_pink"),
            ([0xDB, 0x5F, 0x8C], "color.strong_pink"),
            ([0x8A, 0x58, 0x32], "color.chestnut"),
            ([0x1A, 0x1A, 0x1A], "color.black"),
            ([0x33, 0x31, 0x2F], "color.black"),
            ([0xEC, 0xBD, 0xA2], "color.skin"),
            ([0x3F, 0x8C, 0xFF], "color.blue"),
            ([0xFF, 0xFF, 0xFF], "color.white"),
            ([0xF4, 0xF1, 0xE9], "color.ivory"),
            ([0xC0, 0xC0, 0xC0], "color.light_gray"),
            ([0xE7, 0x64, 0x1D], "color.orange"),
            ([0xC7, 0x20, 0x29], "color.red"),
            ([0x6F, 0xA2, 0xD8], "color.light_blue"),
            ([0x80, 0x80, 0x40], "color.olive"),
            ([0xB6, 0xB6, 0x6B], "color.light_olive"),
        ] {
            assert_eq!(key(color), expected, "{color:?}");
        }
    }

    #[test]
    fn each_offered_color_has_its_own_name() {
        let words: std::collections::BTreeSet<_> = FILAMENTS.iter().map(|(key, _)| text(key)).collect();
        assert!(words.len() == FILAMENTS.len() && !words.contains("?"));
        for (expected, color) in FILAMENTS {
            assert_eq!(key(color), expected);
        }
    }
}
