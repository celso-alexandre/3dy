use std::io::Cursor;

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;

use crate::picture::{picture, png_with_clear_areas};

pub const LONGEST_SIDE: usize = 2048;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Photo {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<[u8; 4]>,
}

impl Photo {
    pub fn read(bytes: &[u8]) -> Option<Self> {
        if let Some((width, height, pixels)) = png_with_clear_areas(bytes) {
            return Some(Self { width, height, pixels }.within(LONGEST_SIDE));
        }
        let found = picture(bytes)?;
        let pixels = found.pixels.iter().map(|[red, green, blue]| [*red, *green, *blue, 255]).collect();
        let photo = Self { width: found.width, height: found.height, pixels }.within(LONGEST_SIDE);
        Some(photo.upright(if bytes.starts_with(&[0xff, 0xd8]) { orientation(bytes).unwrap_or(1) } else { 1 }))
    }

    pub fn within(self, longest: usize) -> Self {
        let step = self.width.max(self.height).div_ceil(longest.max(1)).max(1);
        if step == 1 {
            return self;
        }
        let (width, height) = ((self.width / step).max(1), (self.height / step).max(1));
        let mixed = |column: usize, row: usize| {
            let (mut sums, mut weight, mut count) = ([0_u32; 3], 0_u32, 0_u32);
            for y in row * step..((row + 1) * step).min(self.height) {
                for x in column * step..((column + 1) * step).min(self.width) {
                    let [red, green, blue, seen] = self.pixels[y * self.width + x].map(u32::from);
                    sums = [sums[0] + red * seen, sums[1] + green * seen, sums[2] + blue * seen];
                    (weight, count) = (weight + seen, count + 1);
                }
            }
            let [red, green, blue] = sums.map(|sum| (sum / weight.max(1)) as u8);
            [red, green, blue, (weight / count.max(1)) as u8]
        };
        let pixels = (0..width * height).map(|index| mixed(index % width, index / width)).collect();
        Self { width, height, pixels }
    }

    fn upright(self, orientation: u16) -> Self {
        if !(2..=8).contains(&orientation) {
            return self;
        }
        let is_turned = orientation >= 5;
        let (width, height) = if is_turned { (self.height, self.width) } else { (self.width, self.height) };
        let (right, bottom) = (self.width - 1, self.height - 1);
        let from = |x: usize, y: usize| match orientation {
            2 => (right - x, y),
            3 => (right - x, bottom - y),
            4 => (x, bottom - y),
            5 => (y, x),
            6 => (y, bottom - x),
            7 => (right - y, bottom - x),
            _ => (right - y, x),
        };
        let pixels = (0..width * height).map(|index| from(index % width, index / width)).map(|(x, y)| self.pixels[y * self.width + x]).collect();
        Self { width, height, pixels }
    }

    pub fn to_png(&self) -> Option<Vec<u8>> {
        let is_clear = self.pixels.iter().any(|pixel| pixel[3] < 255);
        let mut bytes = Vec::new();
        let mut encoder = png::Encoder::new(Cursor::new(&mut bytes), u32::try_from(self.width).ok()?, u32::try_from(self.height).ok()?);
        encoder.set_color(if is_clear { png::ColorType::Rgba } else { png::ColorType::Rgb });
        encoder.set_depth(png::BitDepth::Eight);
        let shown = if is_clear { 4 } else { 3 };
        let data: Vec<u8> = self.pixels.iter().flat_map(|pixel| pixel[..shown].iter().copied()).collect();
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(&data).ok()?;
        writer.finish().ok()?;
        Some(bytes)
    }
}

fn orientation(bytes: &[u8]) -> Option<u16> {
    let mut decoder = JpegDecoder::new(ZCursor::new(bytes));
    decoder.decode_headers().ok()?;
    let notes = decoder.exif()?;
    let is_small_first = notes.starts_with(b"II");
    let pair = |at: usize| {
        let two: [u8; 2] = notes.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if is_small_first { u16::from_le_bytes(two) } else { u16::from_be_bytes(two) })
    };
    let four: [u8; 4] = notes.get(4..8)?.try_into().ok()?;
    let start = if is_small_first { u32::from_le_bytes(four) } else { u32::from_be_bytes(four) } as usize;
    let entries = usize::from(pair(start)?);
    (0..entries).map(|entry| start.saturating_add(2 + entry * 12)).find(|at| pair(*at) == Some(0x0112)).and_then(|at| pair(at.checked_add(8)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stripes(width: usize, height: usize) -> Photo {
        let pixels = (0..width * height).map(|index| [(index % width) as u8, (index / width) as u8, 0, 255]).collect();
        Photo { width, height, pixels }
    }

    #[test]
    fn a_photo_survives_as_a_plain_picture() {
        let mut photo = stripes(40, 30);
        assert_eq!(Photo::read(&photo.to_png().unwrap()).unwrap(), photo);
        photo.pixels[5][3] = 0;
        assert_eq!(Photo::read(&photo.to_png().unwrap()).unwrap(), photo);
        let small = stripes(200, 100).within(50);
        assert_eq!((small.width, small.height, small.pixels.len()), (50, 25, 1250));
        assert!(Photo::read(include_bytes!("samples/look.jpg")).is_some());
        assert!(Photo::read(b"").is_none() && Photo::read(b"glTF").is_none());
    }

    #[test]
    fn a_turned_photo_is_put_upright() {
        let photo = stripes(4, 3);
        let corner = |orientation: u16| {
            let turned = photo.clone().upright(orientation);
            (turned.width, turned.height, turned.pixels[0][0], turned.pixels[0][1])
        };
        assert_eq!([corner(1), corner(3), corner(6), corner(8)], [(4, 3, 0, 0), (4, 3, 3, 2), (3, 4, 0, 2), (3, 4, 3, 0)]);
        let mut jpeg = include_bytes!("samples/look.jpg").to_vec();
        let mut notes = b"\xff\xe1\0\x22Exif\0\0II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec();
        notes[3] = (notes.len() - 2) as u8;
        jpeg.splice(2..2, notes);
        assert_eq!(orientation(&jpeg), Some(6));
        let (plain, turned) = (Photo::read(include_bytes!("samples/look.jpg")).unwrap(), Photo::read(&jpeg).unwrap());
        assert_eq!(turned.pixels[0], plain.pixels[(plain.height - 1) * plain.width]);
    }
}
