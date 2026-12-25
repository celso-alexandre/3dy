use slicer_model::Color;

use crate::gcode::{Kind, NO_OBJECT, Share, Sliced};
use crate::problem::Problem;

pub const LARGE: usize = 512;
pub const SMALL: usize = 128;
pub const SCREEN: usize = 260;

#[derive(Clone, Debug, Default)]
pub struct Pictures {
    pub plate: Option<Vec<u8>>,
    pub without_light: Option<Vec<u8>>,
    pub small: Option<Vec<u8>>,
    pub screen: Option<Vec<u8>>,
    pub top: Option<Vec<u8>>,
}

impl Pictures {
    pub fn is_complete(&self) -> bool {
        let Self { plate, without_light, small, screen, top } = self;
        [plate, without_light, small, screen, top].into_iter().all(|picture| picture.as_deref().is_some_and(is_picture))
    }
}

fn encode(pixels: &[u8], size: usize) -> Result<Vec<u8>, Problem> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, size as u32, size as u32);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let written = encoder.write_header().and_then(|mut writer| writer.write_image_data(pixels));
    written.map_err(|error| Problem::BadResult { reason: format!("picture: {error}") })?;
    Ok(bytes)
}

fn draw(sliced: &Sliced, bed: [u32; 3], size: usize, paint: &dyn Fn(u8, u16, f32) -> Option<[u8; 4]>) -> Vec<u8> {
    let scale = size as f32 / bed[0].max(bed[1]).max(1) as f32;
    let highest = sliced.layers.last().map_or(1.0, |layer| layer.z).max(0.01);
    let mut pixels = vec![0_u8; size * size * 4];
    for segment in &sliced.segments {
        if matches!(segment.kind.share(), Share::Purge | Share::Start) || matches!(segment.kind, Kind::Other) {
            continue;
        }
        let Some(color) = paint(segment.tool, segment.object, segment.z / highest) else { continue };
        let along = [segment.to[0] - segment.from[0], segment.to[1] - segment.from[1]];
        let steps = (along[0].hypot(along[1]) * scale * 1.5).ceil().clamp(1.0, 4096.0) as usize;
        let half = f32::from(segment.width) / 2000.0 * scale;
        for step in 0..=steps {
            let place = step as f32 / steps as f32;
            let across = (segment.from[0] + along[0] * place) * scale;
            let down = size as f32 - (segment.from[1] + along[1] * place) * scale;
            for row in (down - half).floor() as i64..=(down + half).floor() as i64 {
                for column in (across - half).floor() as i64..=(across + half).floor() as i64 {
                    if (0..size as i64).contains(&row) && (0..size as i64).contains(&column) {
                        let at = (row as usize * size + column as usize) * 4;
                        pixels[at..at + 4].copy_from_slice(&color);
                    }
                }
            }
        }
    }
    pixels
}

pub fn from_above(sliced: &Sliced, colors: &[Color], bed: [u32; 3], size: usize, has_light: bool) -> Result<Vec<u8>, Problem> {
    let gray = Color { red: 128, green: 128, blue: 128, alpha: 255 };
    let paint = |tool: u8, _: u16, height: f32| {
        let color = colors.get(usize::from(tool)).copied().unwrap_or(gray);
        let light = if has_light { 0.65 + 0.35 * height.clamp(0.0, 1.0) } else { 1.0 };
        let [red, green, blue] = [color.red, color.green, color.blue].map(|part| (f32::from(part) * light) as u8);
        Some([red, green, blue, 255])
    };
    encode(&draw(sliced, bed, size, &paint), size)
}

pub fn identifiers(sliced: &Sliced, identifier: &dyn Fn(u16) -> Option<u32>, bed: [u32; 3]) -> Result<Vec<u8>, Problem> {
    let known: Vec<Option<u32>> = (0..sliced.objects.len() as u16).map(identifier).collect();
    let paint = |_: u8, object: u16, _: f32| {
        let number = known.get(usize::from(object)).copied().flatten().filter(|_| object != NO_OBJECT)?;
        let [red, green, blue, _] = number.to_le_bytes();
        Some([red, green, blue, 255])
    };
    encode(&draw(sliced, bed, LARGE, &paint), LARGE)
}

pub fn is_picture(bytes: &[u8]) -> bool {
    png::Decoder::new(std::io::Cursor::new(bytes)).read_info().is_ok()
}
