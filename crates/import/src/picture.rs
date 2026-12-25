use std::io::Cursor;

use zune_jpeg::JpegDecoder;
use zune_jpeg::zune_core::bytestream::ZCursor;
use zune_jpeg::zune_core::colorspace::ColorSpace;
use zune_jpeg::zune_core::options::DecoderOptions;

use crate::raw::{Picture, Rgb};

const LARGEST_SIDE: u32 = 16_384;
const LARGEST_PNG: usize = 1 << 30;
const MOST_PIXELS: usize = 1 << 26;
const MOST_PIXELS_PER_BYTE: usize = 600;
const MOST_SCANS: usize = 40;

pub fn picture(bytes: &[u8]) -> Option<Picture> {
    if bytes.starts_with(&[0xff, 0xd8]) { jpeg(bytes) } else { png(bytes) }
}

fn finished(width: usize, height: usize, data: &[u8], step: usize) -> Option<Picture> {
    let pixels = data.chunks_exact(step).map(|pixel| if step < 3 { [pixel[0]; 3] } else { [pixel[0], pixel[1], pixel[2]] });
    let pixels: Vec<Rgb> = pixels.take(width * height).collect();
    (pixels.len() == width * height).then_some(Picture { width, height, pixels })
}

fn png(bytes: &[u8]) -> Option<Picture> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: LARGEST_PNG });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width, reader.info().height);
    if width == 0 || height == 0 || width > LARGEST_SIDE || height > LARGEST_SIDE || width as usize * height as usize > MOST_PIXELS {
        return None;
    }
    let mut data = vec![0; reader.output_buffer_size()?];
    let shown = reader.next_frame(&mut data).ok()?;
    finished(width as usize, height as usize, &data, shown.color_type.samples())
}

pub fn png_with_clear_areas(bytes: &[u8]) -> Option<(usize, usize, Vec<[u8; 4]>)> {
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(bytes), png::Limits { bytes: LARGEST_PNG });
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if width == 0 || height == 0 || width.max(height) > LARGEST_SIDE as usize || width * height > MOST_PIXELS {
        return None;
    }
    let step = reader.output_color_type().0.samples();
    if step % 2 == 1 {
        return None;
    }
    let mut data = vec![0; reader.output_buffer_size()?];
    reader.next_frame(&mut data).ok()?;
    let pixels: Vec<[u8; 4]> = data.chunks_exact(step).take(width * height).map(|pixel| if step == 2 { [pixel[0], pixel[0], pixel[0], pixel[1]] } else { [pixel[0], pixel[1], pixel[2], pixel[3]] }).collect();
    (pixels.len() == width * height).then_some((width, height, pixels))
}

fn jpeg(bytes: &[u8]) -> Option<Picture> {
    let options = DecoderOptions::new_safe()
        .set_max_width(LARGEST_SIDE as usize)
        .set_max_height(LARGEST_SIDE as usize)
        .jpeg_set_max_scans(MOST_SCANS)
        .jpeg_set_out_colorspace(ColorSpace::RGB);
    let mut decoder = JpegDecoder::new_with_options(ZCursor::new(bytes), options);
    decoder.decode_headers().ok()?;
    let (width, height) = decoder.dimensions()?;
    let count = width.checked_mul(height)?;
    if count == 0 || count > MOST_PIXELS || count / MOST_PIXELS_PER_BYTE > bytes.len() {
        return None;
    }
    let data = decoder.decode().ok()?;
    finished(width, height, &data, 3)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLES: [&[u8]; 4] =
        [include_bytes!("samples/look.jpg"), include_bytes!("samples/progressive.jpg"), include_bytes!("samples/gray.jpg"), include_bytes!("samples/cmyk.jpg")];

    #[test]
    fn every_kind_of_jpeg_gives_its_colors() {
        for (index, bytes) in SAMPLES.into_iter().enumerate() {
            let found = picture(bytes).unwrap_or_else(|| panic!("sample {index}"));
            assert_eq!((found.width, found.height), (256, 256));
            let at = |x: usize, y: usize| found.pixels[y * 256 + x].map(i32::from);
            let is_near = |found: [i32; 3], wanted: [i32; 3]| found.iter().zip(wanted).all(|(found, wanted)| (found - wanted).abs() < 24);
            if index == 2 {
                assert!(at(128, 64)[0] < 90 && at(10, 200)[0] > 150);
            } else {
                assert!(is_near(at(128, 64), [22, 30, 120]) && is_near(at(10, 200), [231, 183, 61]), "{index} {:?} {:?}", at(128, 64), at(10, 200));
            }
        }
    }

    #[test]
    fn hostile_jpegs_are_refused_without_a_crash() {
        let mut seed = 7_u64;
        let mut random = move |most: usize| {
            seed = seed.wrapping_mul(0x5851_f42d_4c95_7f2d).wrapping_add(0x1405_7b7e_f767_814f);
            (seed >> 33) as usize % most
        };
        for bytes in SAMPLES {
            for end in (0..bytes.len()).step_by(41) {
                picture(&bytes[..end]);
            }
            for _ in 0..1500 {
                let mut broken = bytes.to_vec();
                for _ in 0..=random(6) {
                    let at = random(broken.len());
                    broken[at] = random(256) as u8;
                }
                if let Some(found) = picture(&broken) {
                    assert_eq!(found.pixels.len(), found.width * found.height);
                }
            }
            let frame = bytes.windows(2).position(|pair| pair[0] == 0xff && (pair[1] == 0xc0 || pair[1] == 0xc2)).expect("a frame");
            for side in [0xffff_u16, 0x4000, 0x3000, 0] {
                let mut huge = bytes.to_vec();
                huge[frame + 5..frame + 7].copy_from_slice(&side.to_be_bytes());
                huge[frame + 7..frame + 9].copy_from_slice(&side.to_be_bytes());
                assert!(picture(&huge).is_none(), "{side}");
            }
        }
        for nothing in [&b""[..], b"\xff\xd8", b"\xff\xd8\xff\xd9", b"\xff\xd8\xff\xc0\0\x02"] {
            assert!(picture(nothing).is_none());
        }
    }
}
