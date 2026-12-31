//! Decoding the images sites send, and refusing what only claims to be one.

use crate::store::CoverEffect;

/// Checks that bytes are a whole image, without decoding it, and gives its size.
pub fn validate(bytes: &[u8]) -> Result<(u32, u32), String> {
    if bytes.is_empty() {
        return Err("the site sent an empty image".to_string());
    }
    let head = bytes.iter().position(|b| !b.is_ascii_whitespace()).unwrap_or(0);
    let head = &bytes[head..];
    if head.starts_with(b"<!") || head.starts_with(b"<?xml") || head.to_ascii_lowercase().starts_with(b"<html") {
        return Err("the site sent a web page instead of an image".to_string());
    }
    // A WebP states its length, which tells a cut-off download from a whole one.
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        let declared = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as usize + 8;
        if bytes.len() < declared {
            return Err("the image arrived incomplete".to_string());
        }
    }
    let (w, h) = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| format!("unreadable image: {e}"))?
        .into_dimensions()
        .map_err(|e| format!("unreadable image: {e}"))?;
    if w == 0 || h == 0 {
        return Err("the image is empty".to_string());
    }
    Ok((w, h))
}

/// Decodes an image to RGBA rows, top first.
pub fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), String> {
    let rgba =
        image::load_from_memory(bytes).map_err(|e| format!("unreadable image: {e}"))?.into_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 {
        return Err("the image is empty".to_string());
    }
    Ok((w, h, rgba.into_raw()))
}

/// Decodes an image no larger than it will be drawn, which is what keeps a grid of covers small.
pub fn decode_small(bytes: &[u8], max_width: u32) -> Result<(u32, u32, Vec<u8>), String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("unreadable image: {e}"))?;
    if image.width() == 0 || image.height() == 0 {
        return Err("the image is empty".to_string());
    }
    let image = if image.width() > max_width {
        let height = (u64::from(image.height()) * u64::from(max_width) / u64::from(image.width()))
            .clamp(1, 4096) as u32;
        image.resize_exact(max_width, height, image::imageops::FilterType::Triangle)
    } else if image.height() > 4096 {
        image.crop_imm(0, 0, image.width(), 4096)
    } else {
        image
    };
    let rgba = image.into_rgba8();
    Ok((rgba.width(), rgba.height(), rgba.into_raw()))
}

/// A small JPEG of a part of an image: as wide as the image, `shape` times as tall as wide, and
/// starting `from` of the way down, or as far down as there is that much left.
pub fn part(bytes: &[u8], from: f32, shape: f32, width: u32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("unreadable image: {e}"))?;
    let (w, h) = (image.width(), image.height());
    if w == 0 || h == 0 {
        return Err("the image is empty".to_string());
    }
    let tall = ((w as f32 * shape) as u32).clamp(1, h);
    let top = ((h as f32 * from.clamp(0.0, 1.0)) as u32).min(h - tall);
    let small = image.crop_imm(0, top, w, tall).thumbnail(width, u32::MAX).into_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    small.write_to(&mut out, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Validates and resizes a user-chosen cover image to a clean JPEG for local storage.
pub fn encode_cover(bytes: &[u8], max_width: u32) -> Result<Vec<u8>, String> {
    let image = image::load_from_memory(bytes).map_err(|e| format!("unreadable image: {e}"))?;
    if image.width() == 0 || image.height() == 0 {
        return Err("the image is empty".to_string());
    }
    let small = if image.width() > max_width {
        image.thumbnail(max_width, u32::MAX)
    } else {
        image
    };
    let rgb = small.into_rgb8();
    let mut out = std::io::Cursor::new(Vec::new());
    rgb.write_to(&mut out, image::ImageFormat::Jpeg).map_err(|e| e.to_string())?;
    Ok(out.into_inner())
}

/// Applies a per-series visual effect to decoded RGBA cover pixels.
pub fn apply_effect(w: u32, h: u32, rgba: Vec<u8>, effect: CoverEffect) -> (u32, u32, Vec<u8>) {
    match effect {
        CoverEffect::Normal | CoverEffect::Hidden => (w, h, rgba),
        CoverEffect::Blur => {
            let Some(img) = image::RgbaImage::from_raw(w, h, rgba.clone()) else {
                return (w, h, rgba);
            };
            let out = image::imageops::blur(&img, 5.5);
            (out.width(), out.height(), out.into_raw())
        }
        CoverEffect::HeavyBlur => {
            let Some(img) = image::RgbaImage::from_raw(w, h, rgba.clone()) else {
                return (w, h, rgba);
            };
            let out = image::imageops::blur(&img, 14.0);
            (out.width(), out.height(), out.into_raw())
        }
        CoverEffect::Pixelate => {
            let Some(img) = image::RgbaImage::from_raw(w, h, rgba.clone()) else {
                return (w, h, rgba);
            };
            let blocks_w = 14u32.min(w).max(1);
            let blocks_h = ((u64::from(h) * u64::from(blocks_w)) / u64::from(w).max(1)).max(1) as u32;
            let tiny = image::imageops::resize(&img, blocks_w, blocks_h, image::imageops::FilterType::Triangle);
            let out = image::imageops::resize(&tiny, w, h, image::imageops::FilterType::Nearest);
            (out.width(), out.height(), out.into_raw())
        }
        CoverEffect::Dim => {
            let mut out = rgba;
            for px in out.chunks_exact_mut(4) {
                let luma = 0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32;
                for c in &mut px[..3] {
                    let muted = (*c as f32) * 0.3 + luma * 0.7;
                    *c = (muted * 0.34).clamp(0.0, 255.0) as u8;
                }
            }
            (w, h, out)
        }
        CoverEffect::Grayscale => {
            let mut out = rgba;
            for px in out.chunks_exact_mut(4) {
                let luma = (0.299 * px[0] as f32 + 0.587 * px[1] as f32 + 0.114 * px[2] as f32)
                    .clamp(0.0, 255.0) as u8;
                px[0] = luma;
                px[1] = luma;
                px[2] = luma;
            }
            (w, h, out)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(w, h).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn web_pages_and_cut_off_images_are_refused() {
        assert!(validate(b"").is_err());
        assert!(validate(b"  <!DOCTYPE html><html>").unwrap_err().contains("web page"));
        assert!(validate(b"RIFF\xff\xff\x00\x00WEBPVP8 ").unwrap_err().contains("incomplete"));
        assert_eq!(validate(&png(3, 5)), Ok((3, 5)));
    }

    #[test]
    fn a_part_is_cut_out_where_it_is_asked_for() {
        let mut tall = image::RgbImage::new(400, 4000);
        tall.enumerate_pixels_mut().filter(|(_, y, _)| *y >= 2000).for_each(|(.., p)| *p = image::Rgb([255; 3]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        tall.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let look = |from: f32| decode(&part(bytes.get_ref(), from, 1.45, 200).unwrap()).unwrap();
        let (w, h, dark) = look(0.0);
        assert_eq!((w, h), (200, 290));
        assert!(dark[0] < 10);
        assert!(look(0.5).2[0] > 245 && look(1.0).2[0] > 245, "the end is moved up to fit");
        assert_eq!(decode(&part(&png(300, 100), 0.4, 1.45, 340).unwrap()).unwrap().1, 113);
    }

    #[test]
    fn covers_are_decoded_small() {
        let (w, h, rgba) = decode_small(&png(900, 1200), 300).unwrap();
        assert_eq!((w, h, rgba.len()), (300, 400, 300 * 400 * 4));
        assert_eq!(decode_small(&png(100, 150), 300).unwrap().0, 100);
    }

    #[test]
    fn cover_effects_transform_pixels_and_encode_cover_works() {
        let mut img = image::RgbaImage::new(40, 60);
        for (x, y, p) in img.enumerate_pixels_mut() {
            *p = if x < 20 { image::Rgba([220, 40, 30, 255]) } else { image::Rgba([30, 180, 220, 255]) };
            if y == 0 {
                p[3] = 255;
            }
        }
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
        let encoded = encode_cover(bytes.get_ref(), 30).unwrap();
        let (w, h, rgba) = decode(&encoded).unwrap();
        assert_eq!((w, h), (30, 45));

        for effect in [
            CoverEffect::Blur,
            CoverEffect::HeavyBlur,
            CoverEffect::Pixelate,
            CoverEffect::Dim,
            CoverEffect::Grayscale,
        ] {
            let (ew, eh, out) = apply_effect(w, h, rgba.clone(), effect);
            assert_eq!((ew, eh, out.len()), (w, h, rgba.len()));
            assert_ne!(out, rgba, "{effect:?} should alter pixel data");
        }
    }
}
