use slicer_model::Color;

use crate::gcode::{Kind, NO_OBJECT, Share, Sliced};
use crate::problem::Problem;

pub const LARGE: usize = 512;
pub const SMALL: usize = 128;
pub const SCREEN: usize = 260;
pub const WIDE: [usize; 2] = [230, 110];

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

fn encode(pixels: &[u8], [width, height]: [usize; 2]) -> Result<Vec<u8>, Problem> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, width as u32, height as u32);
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
    encode(&draw(sliced, bed, size, &paint), [size; 2])
}

pub fn identifiers(sliced: &Sliced, identifier: &dyn Fn(u16) -> Option<u32>, bed: [u32; 3]) -> Result<Vec<u8>, Problem> {
    let known: Vec<Option<u32>> = (0..sliced.objects.len() as u16).map(identifier).collect();
    let paint = |_: u8, object: u16, _: f32| {
        let number = known.get(usize::from(object)).copied().flatten().filter(|_| object != NO_OBJECT)?;
        let [red, green, blue, _] = number.to_le_bytes();
        Some([red, green, blue, 255])
    };
    encode(&draw(sliced, bed, LARGE, &paint), [LARGE; 2])
}

pub fn wide(picture: &[u8]) -> Result<Vec<u8>, Problem> {
    let wrong = |reason: String| Problem::BadResult { reason: format!("picture: {reason}") };
    let mut decoder = png::Decoder::new(std::io::Cursor::new(picture));
    decoder.set_transformations(png::Transformations::normalize_to_color8() | png::Transformations::ALPHA);
    let mut reader = decoder.read_info().map_err(|error| wrong(error.to_string()))?;
    let mut pixels = vec![0; reader.output_buffer_size().ok_or_else(|| wrong("too large".into()))?];
    let frame = reader.next_frame(&mut pixels).map_err(|error| wrong(error.to_string()))?;
    let (across, down, parts) = (frame.width as usize, frame.height as usize, frame.color_type.samples());
    let [width, height] = WIDE;
    let mut drawn = vec![0; width * height * 4];
    let margin = (width - height) / 2;
    let span = |at: usize, whole: usize| at * whole / height..((at + 1) * whole / height).max(at * whole / height + 1);
    for (row, column) in (0..height).flat_map(|row| (0..height).map(move |column| (row, column))) {
        let mut sum = [0_u32; 4];
        let mut count = 0;
        for from in span(row, down).flat_map(|y| span(column, across).map(move |x| (y * across + x) * parts)) {
            let Some(pixel) = pixels.get(from..from + parts) else { continue };
            let alpha = u32::from(pixel[parts - 1]);
            for (part, sum) in sum.iter_mut().take(3).enumerate() {
                *sum += u32::from(pixel[if parts < 4 { 0 } else { part }]) * alpha;
            }
            sum[3] += alpha;
            count += 1;
        }
        let at = (row * width + margin + column) * 4;
        for part in 0..3 {
            drawn[at + part] = sum[part].checked_div(sum[3]).unwrap_or(0) as u8;
        }
        drawn[at + 3] = sum[3].checked_div(count).unwrap_or(0) as u8;
    }
    encode(&drawn, WIDE)
}

pub fn is_picture(bytes: &[u8]) -> bool {
    png::Decoder::new(std::io::Cursor::new(bytes)).read_info().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wide_picture_keeps_the_drawing_in_the_middle() {
        let red = [200, 10, 10, 255].repeat(SCREEN * SCREEN);
        let wide = wide(&encode(&red, [SCREEN; 2]).expect("drawn")).expect("a picture");
        let mut reader = png::Decoder::new(std::io::Cursor::new(&wide)).read_info().expect("read");
        let mut pixels = vec![0; reader.output_buffer_size().expect("small")];
        let frame = reader.next_frame(&mut pixels).expect("pixels");
        assert_eq!([frame.width as usize, frame.height as usize], WIDE);
        assert_eq!((&pixels[..4], &pixels[115 * 4..116 * 4]), (&[0; 4][..], &[200, 10, 10, 255][..]));
    }
}
