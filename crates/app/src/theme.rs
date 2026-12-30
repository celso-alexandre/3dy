use eframe::egui::{self, Align2, Color32, FontFamily, FontId, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2, pos2, vec2};
use slicer_language::{ENGLISH, LANGUAGES, Language, Script};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub chrome: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub line: Color32,
    pub strong_line: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub on_accent: Color32,
    pub warning: Color32,
    pub bar: Color32,
    pub on_bar: Color32,
    pub claude: Color32,
    pub on_claude: Color32,
    pub canvas: [f32; 3],
    pub bed: [f32; 3],
    pub bed_shadow: [f32; 3],
    pub bed_line: [f32; 3],
    pub bed_edge: [f32; 3],
    pub tower: [f32; 3],
}

const fn hex(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

const fn part(value: u32) -> [f32; 3] {
    [(value >> 16 & 255) as f32 / 255.0, (value >> 8 & 255) as f32 / 255.0, (value & 255) as f32 / 255.0]
}

pub const LIGHT: Theme = Theme {
    dark: false,
    chrome: hex(0xD5D8D6),
    panel: hex(0xF1F2F0),
    raised: hex(0xFFFFFF),
    hover: hex(0xE4E7E4),
    pressed: hex(0xD6DAD7),
    line: hex(0xD3D7D4),
    strong_line: hex(0xA9B0AC),
    text: hex(0x1B211F),
    muted: hex(0x59625E),
    accent: hex(0x0B5D66),
    on_accent: hex(0xFFFFFF),
    warning: hex(0xA33B16),
    bar: hex(0x232A28),
    on_bar: hex(0xF1F2F0),
    claude: hex(0x5A48B0),
    on_claude: hex(0xFFFFFF),
    canvas: part(0xDEE1DF),
    bed: part(0xC3C8C5),
    bed_shadow: part(0xA7ADAA),
    bed_line: part(0xB5BBB8),
    bed_edge: part(0x8B9490),
    tower: part(0x5F6965),
};

pub const DARK: Theme = Theme {
    dark: true,
    chrome: hex(0x121514),
    panel: hex(0x1B1F1E),
    raised: hex(0x262B29),
    hover: hex(0x2D3331),
    pressed: hex(0x383F3C),
    line: hex(0x303634),
    strong_line: hex(0x56605C),
    text: hex(0xE6E9E7),
    muted: hex(0x9BA5A1),
    accent: hex(0x5CB7BF),
    on_accent: hex(0x0B1414),
    warning: hex(0xF0906A),
    bar: hex(0xE6E9E7),
    on_bar: hex(0x1B1F1E),
    claude: hex(0xB3A6FF),
    on_claude: hex(0x17122E),
    canvas: part(0x2A2F2D),
    bed: part(0x424946),
    bed_shadow: part(0x323836),
    bed_line: part(0x505855),
    bed_edge: part(0x7B8581),
    tower: part(0xA9B3AF),
};

fn system_font(script: Script) -> Option<(PathBuf, u32)> {
    const FOLDERS: [&str; 3] = ["/usr/share/fonts", "/usr/local/share/fonts", "/run/host/fonts"];
    let (names, index): (&[&str], u32) = match script {
        Script::Common => return None,
        Script::Japanese => (&["NotoSansCJK", "NotoSansJP", "NotoSansCJKjp"], 0),
        Script::Korean => (&["NotoSansCJK", "NotoSansKR", "NotoSansCJKkr"], 1),
        Script::SimplifiedChinese => (&["NotoSansCJK", "NotoSansSC", "NotoSansCJKsc"], 2),
        Script::TraditionalChinese => (&["NotoSansCJK", "NotoSansTC", "NotoSansCJKtc"], 3),
        Script::Thai => (&["NotoSansThai"], 0),
    };
    let mut waiting: Vec<PathBuf> = FOLDERS.map(PathBuf::from).to_vec();
    let mut found: Vec<(usize, bool, PathBuf)> = Vec::new();
    while let Some(folder) = waiting.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let Ok(kind) = entry.file_type() else { continue };
            if kind.is_dir() {
                waiting.push(entry.path());
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let Some((stem, "ttf" | "otf" | "ttc")) = name.rsplit_once('.') else { continue };
            let family = stem.split(['-', '[']).next().unwrap_or_default();
            if let Some(rank) = names.iter().position(|known| *known == family) {
                let is_plain = ["Regular", "VF", "[wght]", "[wdth,wght]"].iter().any(|end| stem.ends_with(end));
                found.push((rank, !is_plain, entry.path()));
            }
        }
    }
    let (_, _, path) = found.into_iter().min()?;
    let is_collection = path.extension().is_some_and(|end| end == "ttc");
    Some((path, if is_collection { index } else { 0 }))
}

fn kept_font(path: PathBuf) -> Option<&'static [u8]> {
    static KEPT: Mutex<Vec<(PathBuf, &'static [u8])>> = Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, bytes)) = kept.iter().find(|(known, _)| *known == path) {
        return Some(bytes);
    }
    let bytes: &'static [u8] = std::fs::read(&path).ok()?.leak();
    kept.push((path, bytes));
    Some(bytes)
}

pub fn shown_languages() -> impl Iterator<Item = &'static Language> {
    static SHOWN: OnceLock<Vec<&'static Language>> = OnceLock::new();
    SHOWN.get_or_init(|| LANGUAGES.iter().filter(|language| language.script == Script::Common || system_font(language.script).is_some()).collect()).iter().copied()
}

pub fn install_fonts(ctx: &egui::Context, for_every_script: bool) {
    let mut fonts = egui::FontDefinitions::default();
    let script = slicer_language::current().script;
    let own = system_font(script).and_then(|(path, index)| Some((kept_font(path)?, index)));
    if own.is_none() && script != Script::Common {
        slicer_language::choose(&LANGUAGES[ENGLISH]);
    }
    let weights: [(&str, &[u8]); 3] = [
        ("regular", include_bytes!("../assets/Inter-Regular.ttf")),
        ("medium", include_bytes!("../assets/Inter-Medium.ttf")),
        ("semibold", include_bytes!("../assets/Inter-SemiBold.ttf")),
    ];
    let mut fallback = fonts.families[&FontFamily::Proportional].clone();
    if for_every_script {
        let mut others: Vec<PathBuf> = LANGUAGES.iter().filter_map(|language| Some(system_font(language.script)?.0)).collect();
        others.sort();
        others.dedup();
        for (path, bytes) in others.into_iter().filter_map(|path| Some((path.display().to_string(), kept_font(path)?))) {
            let mut data = egui::FontData::from_static(bytes);
            data.tweak.coords.push(b"wght", 400.0);
            fonts.font_data.insert(path.clone(), Arc::new(data));
            fallback.push(path);
        }
    }
    for ((name, data), weight) in weights.into_iter().zip([400.0, 500.0, 600.0]) {
        fonts.font_data.insert(name.into(), Arc::new(egui::FontData::from_static(data)));
        let mut family = vec![name.to_string()];
        if let Some((bytes, index)) = own {
            let mut data = egui::FontData::from_static(bytes);
            data.index = index;
            data.tweak.coords.push(b"wght", weight);
            fonts.font_data.insert(format!("script {name}"), Arc::new(data));
            family.push(format!("script {name}"));
        }
        family.extend(fallback.iter().cloned());
        fonts.families.insert(FontFamily::Name(name.into()), family.clone());
        if name == "regular" {
            fonts.families.insert(FontFamily::Proportional, family);
        }
    }
    ctx.set_fonts(fonts);
}

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}
pub fn medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("medium".into()))
}
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}

impl Theme {
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(if self.dark { egui::Theme::Dark } else { egui::Theme::Light });
        ctx.all_styles_mut(|style| {
            let visuals = &mut style.visuals;
            visuals.disabled_alpha = 1.0;
            visuals.interact_cursor = Some(egui::CursorIcon::PointingHand);
            visuals.override_text_color = Some(self.text);
            visuals.panel_fill = self.panel;
            visuals.window_fill = self.raised;
            visuals.window_stroke = Stroke::new(1.0, self.line);
            visuals.window_corner_radius = 6.0.into();
            visuals.selection.bg_fill = self.accent.gamma_multiply(0.3);
            visuals.selection.stroke = Stroke::new(1.0, self.accent);
            visuals.text_cursor.stroke = Stroke::new(1.5, self.accent);
            style.spacing.scroll = egui::style::ScrollStyle::floating();
            style.interaction.tooltip_delay = 0.6;
        });
    }

    pub fn color(value: [u8; 3]) -> Color32 {
        Color32::from_rgb(value[0], value[1], value[2])
    }

    pub fn swatch(&self, painter: &Painter, center: Pos2, radius: f32, color: [u8; 3]) {
        painter.circle(center, radius, Self::color(color), Stroke::new(1.0, self.text.gamma_multiply(0.28)));
    }

    pub fn switch(&self, painter: &Painter, center: Pos2, is_on: bool, is_enabled: bool) {
        let track = Rect::from_center_size(center, vec2(38.0, 21.0));
        let color = if is_on { self.accent } else { self.strong_line };
        painter.rect_filled(track, 10.5, if is_enabled { color } else { color.gamma_multiply(0.5) });
        let x = if is_on { track.max.x - 10.5 } else { track.min.x + 10.5 };
        painter.circle_filled(pos2(x, center.y), 7.5, if is_on { self.on_accent } else { Color32::WHITE });
    }

    pub fn popup(&self, painter: &Painter, rect: Rect) {
        let shadow = egui::epaint::Shadow { offset: [0, 4], blur: 18, spread: 0, color: Color32::from_black_alpha(if self.dark { 120 } else { 48 }) };
        painter.add(shadow.as_shape(rect, 7.0));
        painter.rect(rect, 7.0, self.raised, Stroke::new(1.0, self.line), StrokeKind::Outside);
    }

    pub fn text(&self, painter: &Painter, at: Pos2, align: Align2, text: &str, font: FontId, color: Color32, width: f32) -> Rect {
        let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
        job.wrap = egui::text::TextWrapping { max_width: width, max_rows: 1, break_anywhere: true, ..Default::default() };
        let galley = painter.layout_job(job);
        let rect = align.anchor_size(at, galley.size());
        painter.galley(rect.min, galley, color);
        rect
    }

    pub fn paragraph(&self, painter: &Painter, at: Pos2, text: &str, font: FontId, color: Color32, width: f32) -> Rect {
        let galley = painter.layout(text.into(), font, color, width);
        let rect = Rect::from_min_size(at, galley.size());
        painter.galley(at, galley, color);
        rect
    }

    pub fn spool(&self, painter: &Painter, center: Pos2, radius: f32, color: Option<[u8; 3]>) {
        let ring = |r: f32, stroke: Stroke| painter.circle_stroke(center, r, stroke);
        let Some(color) = color else {
            for i in 0..28 {
                let (a, b) = (i as f32 / 28.0 * std::f32::consts::TAU, (i as f32 + 0.5) / 28.0 * std::f32::consts::TAU);
                painter.line_segment([center + Vec2::angled(a) * radius, center + Vec2::angled(b) * radius], Stroke::new(1.0, self.strong_line));
            }
            ring(radius * 0.3, Stroke::new(1.0, self.line));
            return;
        };
        let fill = Self::color(color);
        let (rim, edge) = if self.dark { (hex(0x6C7672), hex(0x93A09A)) } else { (hex(0xBFC5C2), hex(0x7F8985)) };
        painter.circle(center, radius, rim, Stroke::new(1.0, edge));
        painter.circle_filled(center, radius - 3.0, fill);
        let light = color.iter().map(|c| *c as u32).sum::<u32>() > 330;
        let winding = if light { Color32::from_black_alpha(20) } else { Color32::from_white_alpha(20) };
        let mut r = radius * 0.44;
        while r < radius - 4.0 {
            ring(r, Stroke::new(0.75, winding));
            r += 2.1;
        }
        let border = if self.dark { Color32::from_white_alpha(70) } else { Color32::from_black_alpha(50) };
        ring(radius - 3.0, Stroke::new(1.0, border));
        painter.circle(center, radius * 0.4, rim, Stroke::new(1.0, edge));
        painter.circle(center, radius * 0.24, self.panel, Stroke::new(1.0, edge));
    }

    pub fn printer(&self, painter: &Painter, rect: Rect, printer: usize, ink: Color32) {
        let s = rect.width() / 60.0;
        let at = |x: f32, y: f32| rect.min + vec2(x, y) * s;
        let body = if self.dark { hex(0x343B38) } else { hex(0xE3E6E4) };
        let stroke = Stroke::new(1.2, ink);
        let block = |x: f32, y: f32, w: f32, h: f32, fill: Color32| {
            painter.rect(Rect::from_min_size(at(x, y), vec2(w, h) * s), 1.0, fill, stroke, StrokeKind::Middle);
        };
        let line = |a: (f32, f32), b: (f32, f32), width: f32| {
            painter.line_segment([at(a.0, a.1), at(b.0, b.1)], Stroke::new(width, ink));
        };
        let reel = |x: f32, y: f32, r: f32| {
            painter.circle(at(x, y), r * s, body, stroke);
            painter.circle_filled(at(x, y), r * s * 0.28, ink);
        };
        match printer {
            2 => {
                block(8.0, 48.0, 40.0, 7.0, body);
                block(40.0, 10.0, 7.0, 38.0, body);
                block(10.0, 24.0, 34.0, 4.5, body);
                block(17.0, 20.0, 10.0, 12.0, self.raised);
                line((22.0, 32.0), (22.0, 35.5), 2.0);
                block(9.0, 42.0, 28.0, 2.6, ink);
                reel(53.0, 20.0, 6.0);
            }
            3 => {
                block(11.0, 14.0, 38.0, 42.0, body);
                block(15.0, 19.0, 30.0, 29.0, self.raised);
                block(16.0, 26.0, 28.0, 3.0, body);
                block(26.0, 23.5, 8.0, 9.0, body);
                line((30.0, 32.5), (30.0, 35.5), 2.0);
                block(18.0, 43.0, 24.0, 2.6, ink);
                block(14.0, 4.0, 32.0, 9.0, body);
                (0..4).for_each(|i| reel(18.8 + i as f32 * 7.5, 8.5, 2.9));
            }
            _ => {
                let shift = if printer == 1 { -6.0 } else { 0.0 };
                block(10.0 + shift, 49.0, 40.0, 7.0, body);
                block(11.0 + shift, 16.0, 5.0, 33.0, body);
                block(44.0 + shift, 16.0, 5.0, 33.0, body);
                block(9.0 + shift, 11.5, 42.0, 5.0, body);
                block(16.0 + shift, 27.0, 28.0, 4.0, body);
                block(25.0 + shift, 23.0, 10.0, 12.0, self.raised);
                line((30.0 + shift, 35.0), (30.0 + shift, 38.5), 2.0);
                block(15.0 + shift, 44.0, 30.0, 2.6, ink);
                let reels = if printer == 1 { 3 } else { 4 };
                for i in 0..reels {
                    reel(30.0 + shift + (i as f32 - (reels as f32 - 1.0) / 2.0) * 9.6, 6.0, 4.3);
                }
                if printer == 1 {
                    block(48.0, 33.0, 12.0, 23.0, body);
                    for i in 0..4 {
                        line((50.5, 37.0 + i as f32 * 5.0), (57.5, 37.0 + i as f32 * 5.0), 1.6);
                    }
                }
            }
        }
    }

    pub fn icon(&self, painter: &Painter, center: Pos2, icon: Icon, color: Color32) {
        let stroke = Stroke::new(1.5, color);
        let at = |x: f32, y: f32| center + vec2(x, y);
        let path = |points: &[(f32, f32)]| {
            painter.add(Shape::line(points.iter().map(|(x, y)| at(*x, *y)).collect(), stroke));
        };
        match icon {
            Icon::Play => {
                let corners = [vec2(-3.6, -5.2), vec2(5.4, 0.0), vec2(-3.6, 5.2)].map(|corner| center + corner);
                painter.add(Shape::convex_polygon(corners.to_vec(), color, Stroke::NONE));
            }
            Icon::Arrow => {
                painter.add(Shape::closed_line([(-4.5, -7.0), (-4.5, 6.0), (-1.2, 3.0), (1.0, 7.5), (3.2, 6.5), (1.1, 2.1), (5.5, 1.8)].map(|(x, y)| at(x, y)).to_vec(), stroke));
            }
            Icon::Hand => {
                path(&[(-3.6, 1.8), (-3.6, -4.2), (-2.6, -5.2), (-1.6, -4.2), (-1.6, -0.6)]);
                path(&[(-1.6, -4.6), (-1.6, -6.0), (-0.5, -7.0), (0.6, -6.0), (0.6, -0.8)]);
                path(&[(0.6, -4.8), (1.6, -5.8), (2.7, -4.8), (2.7, -0.4)]);
                path(&[(2.7, -2.8), (3.7, -3.7), (4.8, -2.8), (4.8, 2.6), (3.4, 6.0), (0.8, 7.2), (-1.8, 6.6), (-4.0, 4.4), (-6.6, 0.6), (-6.4, -0.8), (-5.0, -0.8), (-3.6, 0.8)]);
            }
            Icon::Turn => {
                let round = |wide: f32, tall: f32, from: i32, to: i32| (from..=to).map(|step| { let angle = (step as f32 * 10.0).to_radians(); at(angle.cos() * wide, angle.sin() * tall) }).collect::<Vec<_>>();
                painter.add(Shape::line(round(7.5, 3.0, -4, 25), stroke));
                painter.add(Shape::line(round(3.0, 7.5, 0, 36), Stroke::new(1.1, color)));
                path(&[(1.8, -5.6), (5.2, -2.4), (1.2, -0.6)]);
            }
            Icon::Check => path(&[(-4.0, 0.2), (-1.2, 3.0), (4.2, -3.2)]),
            Icon::Close => {
                path(&[(-3.6, -3.6), (3.6, 3.6)]);
                path(&[(3.6, -3.6), (-3.6, 3.6)]);
            }
            Icon::Plus => {
                path(&[(-5.0, 0.0), (5.0, 0.0)]);
                path(&[(0.0, -5.0), (0.0, 5.0)]);
            }
            Icon::Minus => path(&[(-5.0, 0.0), (5.0, 0.0)]),
            Icon::Forward => path(&[(-2.5, -5.0), (2.5, 0.0), (-2.5, 5.0)]),
            Icon::Back => path(&[(2.5, -5.0), (-2.5, 0.0), (2.5, 5.0)]),
            Icon::More => {
                for x in [-4.5, 0.0, 4.5] {
                    painter.circle_filled(at(x, 0.0), 1.4, color);
                }
            }
            Icon::Undo | Icon::Redo => {
                let side = if matches!(icon, Icon::Undo) { 1.0 } else { -1.0 };
                let mut arc = vec![at(-5.5 * side, -2.5)];
                arc.extend((0..=12).map(|i| {
                    let angle = -std::f32::consts::FRAC_PI_2 + i as f32 / 12.0 * std::f32::consts::PI;
                    at((1.5 + 3.8 * angle.cos()) * side, 1.3 + 3.8 * angle.sin())
                }));
                arc.push(at(-2.0 * side, 5.1));
                painter.add(Shape::line(arc, stroke));
                path(&[(-2.6 * side, -5.6), (-5.7 * side, -2.5), (-2.6 * side, 0.6)]);
            }
            Icon::Language => {
                painter.circle_stroke(center, 5.6, stroke);
                painter.line_segment([center - vec2(5.6, 0.0), center + vec2(5.6, 0.0)], stroke);
                let meridian = (0..=24).map(|i| {
                    let turn = Vec2::angled(i as f32 / 24.0 * std::f32::consts::TAU) * 5.6;
                    center + vec2(turn.x * 0.45, turn.y)
                });
                painter.add(Shape::line(meridian.collect(), stroke));
            }
            Icon::Theme => {
                painter.circle_stroke(center, 5.2, stroke);
                let half = (0..=16).map(|i| center + Vec2::angled(-std::f32::consts::FRAC_PI_2 + i as f32 / 16.0 * std::f32::consts::PI) * 5.2);
                painter.add(Shape::convex_polygon(half.collect(), color, Stroke::NONE));
            }
        }
    }
}

#[derive(Clone, Copy)]
pub enum Icon {
    Check,
    Play,
    Close,
    Plus,
    Minus,
    More,
    Undo,
    Redo,
    Theme,
    Language,
    Back,
    Forward,
    Arrow,
    Hand,
    Turn,
}

pub fn inset(rect: Rect, x: f32, y: f32) -> Rect {
    Rect::from_min_max(pos2(rect.min.x + x, rect.min.y + y), pos2(rect.max.x - x, rect.max.y - y))
}
