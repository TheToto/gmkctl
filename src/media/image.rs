use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, GenericImageView, ImageReader, RgbImage};

use crate::protocol::packet::{DISPLAY_HEIGHT, DISPLAY_WIDTH, FRAME_BLOCK_SIZE, PIXEL_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum FitMode {
    /// Preserves aspect ratio inside 240x135 with black letterboxing.
    Contain,
    /// Preserves aspect ratio, fills 240x135 and center-crops overflow.
    Cover,
    /// Stretches to exact 240x135.
    Stretch,
}

#[derive(Debug, Clone)]
pub struct EncodedAnimation {
    pub frame_count: usize,
    pub delay_ms: u16,
    /// Concatenated 65,536-byte blocks (RGB565 big-endian + zero padding).
    pub data: Vec<u8>,
}

/// Returns a single 65,536-byte all-black frame block.
pub fn blank_frame() -> Vec<u8> {
    vec![0u8; FRAME_BLOCK_SIZE]
}

/// Converts a single RGB888 image (already sized to `width x height`) into a 65,536-byte
/// big-endian RGB565 frame block.
pub fn encode_rgb565_block(rgb: &RgbImage) -> Vec<u8> {
    let mut block = vec![0u8; FRAME_BLOCK_SIZE];
    let mut offset = 0usize;
    for pixel in rgb.pixels() {
        let [r, g, b] = pixel.0;
        let r5 = (r as u16 >> 3) & 0x1F;
        let g6 = (g as u16 >> 2) & 0x3F;
        let b5 = (b as u16 >> 3) & 0x1F;
        let rgb565 = (r5 << 11) | (g6 << 5) | b5;
        let be = rgb565.to_be_bytes();
        if offset + 1 < PIXEL_BYTES {
            block[offset] = be[0];
            block[offset + 1] = be[1];
        }
        offset += 2;
    }
    block
}

/// Resizes/crops `img` to `target_w x target_h` according to `fit` and returns an RGB888 image.
pub fn fit_image(img: &DynamicImage, target_w: u32, target_h: u32, fit: FitMode) -> RgbImage {
    let (src_w, src_h) = img.dimensions();
    if src_w == target_w && src_h == target_h {
        return img.to_rgb8();
    }

    match fit {
        FitMode::Stretch => img
            .resize_exact(target_w, target_h, FilterType::Lanczos3)
            .to_rgb8(),
        FitMode::Contain => {
            let resized = img.resize(target_w, target_h, FilterType::Lanczos3).to_rgb8();
            let (rw, rh) = resized.dimensions();
            let mut canvas = RgbImage::new(target_w, target_h); // zero-initialized = black
            let x_off = (target_w - rw) / 2;
            let y_off = (target_h - rh) / 2;
            image::imageops::overlay(&mut canvas, &resized, x_off as i64, y_off as i64);
            canvas
        }
        FitMode::Cover => {
            let resized = img
                .resize_to_fill(target_w, target_h, FilterType::Lanczos3)
                .to_rgb8();
            resized
        }
    }
}

fn is_gif_file(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("gif"))
    {
        return true;
    }
    if let Ok(mut file) = File::open(path) {
        use std::io::Read;
        let mut magic = [0u8; 6];
        if file.read_exact(&mut magic).is_ok() {
            return &magic == b"GIF87a" || &magic == b"GIF89a";
        }
    }
    false
}

/// Decodes a static image or animated GIF into 65,536-byte RGB565-BE frame blocks.
pub fn load_media(
    path: &Path,
    width: u32,
    height: u32,
    fit: FitMode,
    max_frames: Option<usize>,
) -> Result<EncodedAnimation> {
    if is_gif_file(path) {
        let file = File::open(path)
            .with_context(|| format!("failed to open GIF {}", path.display()))?;
        let decoder = GifDecoder::new(BufReader::new(file))
            .with_context(|| format!("failed to decode GIF {}", path.display()))?;
        let raw_frames = decoder
            .into_frames()
            .collect_frames()
            .with_context(|| format!("failed to read GIF frames from {}", path.display()))?;

        if raw_frames.is_empty() {
            bail!("GIF {} contains no frames", path.display());
        }

        let (num, den) = raw_frames[0].delay().numer_denom_ms();
        let delay_ms = if den == 0 {
            100
        } else {
            (num / den).clamp(60, u16::MAX as u32) as u16
        };

        let indices: Vec<usize> = match max_frames {
            Some(limit) if limit > 0 && raw_frames.len() > limit => (0..limit)
                .map(|i| i * raw_frames.len() / limit)
                .collect(),
            _ => (0..raw_frames.len()).collect(),
        };

        let mut data = Vec::with_capacity(indices.len() * FRAME_BLOCK_SIZE);
        for idx in &indices {
            let dyn_img = DynamicImage::ImageRgba8(raw_frames[*idx].buffer().clone());
            let rgb = fit_image(&dyn_img, width, height, fit);
            data.extend_from_slice(&encode_rgb565_block(&rgb));
        }

        Ok(EncodedAnimation {
            frame_count: indices.len(),
            delay_ms,
            data,
        })
    } else {
        let img = ImageReader::open(path)
            .with_context(|| format!("failed to open image {}", path.display()))?
            .decode()
            .with_context(|| format!("failed to decode image {}", path.display()))?;
        let rgb = fit_image(&img, width, height, fit);
        let data = encode_rgb565_block(&rgb);
        Ok(EncodedAnimation {
            frame_count: 1,
            delay_ms: 100,
            data,
        })
    }
}

pub fn default_dimensions() -> (u32, u32) {
    (DISPLAY_WIDTH, DISPLAY_HEIGHT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    #[test]
    fn test_rgb565_big_endian_colors() {
        let mut img = RgbImage::new(DISPLAY_WIDTH, DISPLAY_HEIGHT);
        img.put_pixel(0, 0, Rgb([255, 0, 0])); // red -> 0xF800
        img.put_pixel(1, 0, Rgb([0, 255, 0])); // green -> 0x07E0
        img.put_pixel(2, 0, Rgb([0, 0, 255])); // blue -> 0x001F
        img.put_pixel(3, 0, Rgb([255, 255, 255])); // white -> 0xFFFF

        let block = encode_rgb565_block(&img);
        assert_eq!(block.len(), FRAME_BLOCK_SIZE);
        assert_eq!(&block[0..8], &[0xF8, 0x00, 0x07, 0xE0, 0x00, 0x1F, 0xFF, 0xFF]);
        // Padding after PIXEL_BYTES must be zeros
        assert!(block[PIXEL_BYTES..].iter().all(|&b| b == 0));
    }

    #[test]
    fn test_fit_modes_output_dimensions() {
        let src = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([200, 100, 50])));
        for mode in [FitMode::Contain, FitMode::Cover, FitMode::Stretch] {
            let out = fit_image(&src, DISPLAY_WIDTH, DISPLAY_HEIGHT, mode);
            assert_eq!(out.dimensions(), (DISPLAY_WIDTH, DISPLAY_HEIGHT));
        }
        // Contain on a square image leaves black bars on left/right
        let contained = fit_image(&src, DISPLAY_WIDTH, DISPLAY_HEIGHT, FitMode::Contain);
        assert_eq!(contained.get_pixel(0, 0), &Rgb([0, 0, 0]));
        assert_ne!(contained.get_pixel(DISPLAY_WIDTH / 2, DISPLAY_HEIGHT / 2), &Rgb([0, 0, 0]));
    }
}
