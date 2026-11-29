use std::fs::File;
use std::io::BufReader;
use std::path::Path;

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use image::codecs::gif::GifDecoder;
use image::imageops::FilterType;
use image::{AnimationDecoder, DynamicImage, GenericImageView, ImageReader, RgbImage};
use serde::{Deserialize, Serialize};

use crate::protocol::packet::{DISPLAY_HEIGHT, DISPLAY_WIDTH, FRAME_BLOCK_SIZE, PIXEL_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FitMode {
    /// Preserves aspect ratio inside 240x135 with black letterboxing.
    Contain,
    /// Preserves aspect ratio, fills 240x135 and center-crops overflow.
    Cover,
    /// Stretches to exact 240x135.
    #[default]
    Stretch,
}

/// Normalized crop rectangle (`0.0..=1.0` relative to source image dimensions).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CropRect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl CropRect {
    pub fn full() -> Self {
        Self {
            x: 0.0,
            y: 0.0,
            w: 1.0,
            h: 1.0,
        }
    }

    /// Largest centered rectangle inside `(src_w, src_h)` matching `target_w : target_h`.
    pub fn centered_aspect(src_w: u32, src_h: u32, target_w: u32, target_h: u32) -> Self {
        if src_w == 0 || src_h == 0 || target_w == 0 || target_h == 0 {
            return Self::full();
        }
        let src_aspect = src_w as f64 / src_h as f64;
        let target_aspect = target_w as f64 / target_h as f64;
        if src_aspect > target_aspect {
            let w = (target_aspect / src_aspect).clamp(0.01, 1.0);
            Self {
                x: (1.0 - w) * 0.5,
                y: 0.0,
                w,
                h: 1.0,
            }
        } else {
            let h = (src_aspect / target_aspect).clamp(0.01, 1.0);
            Self {
                x: 0.0,
                y: (1.0 - h) * 0.5,
                w: 1.0,
                h,
            }
        }
    }

    pub fn to_pixel_rect(&self, src_w: u32, src_h: u32) -> (u32, u32, u32, u32) {
        if src_w == 0 || src_h == 0 {
            return (0, 0, 1, 1);
        }
        let x0 = (self.x.clamp(0.0, 1.0) * src_w as f64).round() as u32;
        let y0 = (self.y.clamp(0.0, 1.0) * src_h as f64).round() as u32;
        let x0 = x0.min(src_w.saturating_sub(1));
        let y0 = y0.min(src_h.saturating_sub(1));
        let pw = (self.w.clamp(0.0, 1.0) * src_w as f64).round() as u32;
        let ph = (self.h.clamp(0.0, 1.0) * src_h as f64).round() as u32;
        let pw = pw.max(1).min(src_w - x0);
        let ph = ph.max(1).min(src_h - y0);
        (x0, y0, pw, ph)
    }
}

#[derive(Debug, Clone)]
pub struct RawAnimation {
    pub frames: Vec<DynamicImage>,
    pub delay_ms: u16,
    pub width: u32,
    pub height: u32,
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

/// Quantizes an 8-bit RGB pixel through 16-bit RGB565 and expands back to 8-bit RGB
/// so live previews accurately reflect the LCD color depth.
pub fn rgb565_quantize(r: u8, g: u8, b: u8) -> (u8, u8, u8) {
    let r5 = (r >> 3) & 0x1F;
    let g6 = (g >> 2) & 0x3F;
    let b5 = (b >> 3) & 0x1F;
    ((r5 << 3) | (r5 >> 2), (g6 << 2) | (g6 >> 4), (b5 << 3) | (b5 >> 2))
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
        FitMode::Cover => img
            .resize_to_fill(target_w, target_h, FilterType::Lanczos3)
            .to_rgb8(),
    }
}

/// Crops `img` using `crop` (if provided) and resizes to `target_w x target_h`.
pub fn crop_and_resize(
    img: &DynamicImage,
    target_w: u32,
    target_h: u32,
    crop: Option<CropRect>,
    fit: FitMode,
) -> RgbImage {
    match crop {
        Some(rect) => {
            let (src_w, src_h) = img.dimensions();
            let (px, py, pw, ph) = rect.to_pixel_rect(src_w, src_h);
            let cropped = img.crop_imm(px, py, pw, ph);
            if pw == target_w && ph == target_h {
                cropped.to_rgb8()
            } else {
                cropped
                    .resize_exact(target_w, target_h, FilterType::Lanczos3)
                    .to_rgb8()
            }
        }
        None => fit_image(img, target_w, target_h, fit),
    }
}

pub fn subsample_indices(total: usize, max_frames: Option<usize>) -> Vec<usize> {
    match max_frames {
        Some(limit) if limit > 0 && total > limit => {
            (0..limit).map(|i| i * total / limit).collect()
        }
        _ => (0..total).collect(),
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

/// Decodes a static image or animated GIF into raw `DynamicImage` frames once.
pub fn load_raw_frames(path: &Path) -> Result<RawAnimation> {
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

        let frames: Vec<DynamicImage> = raw_frames
            .into_iter()
            .map(|f| DynamicImage::ImageRgba8(f.into_buffer()))
            .collect();
        let (width, height) = frames[0].dimensions();

        Ok(RawAnimation {
            frames,
            delay_ms,
            width,
            height,
        })
    } else {
        let img = ImageReader::open(path)
            .with_context(|| format!("failed to open image {}", path.display()))?
            .decode()
            .with_context(|| format!("failed to decode image {}", path.display()))?;
        let (width, height) = img.dimensions();
        Ok(RawAnimation {
            frames: vec![img],
            delay_ms: 100,
            width,
            height,
        })
    }
}

/// Encodes already-loaded `RawAnimation` frames into 65,536-byte RGB565-BE blocks.
pub fn encode_raw_frames(
    anim: &RawAnimation,
    target_w: u32,
    target_h: u32,
    crop: Option<CropRect>,
    fit: FitMode,
    max_frames: Option<usize>,
) -> EncodedAnimation {
    let indices = subsample_indices(anim.frames.len(), max_frames);
    let mut data = Vec::with_capacity(indices.len() * FRAME_BLOCK_SIZE);
    for idx in &indices {
        let rgb = crop_and_resize(&anim.frames[*idx], target_w, target_h, crop, fit);
        data.extend_from_slice(&encode_rgb565_block(&rgb));
    }
    EncodedAnimation {
        frame_count: indices.len(),
        delay_ms: anim.delay_ms,
        data,
    }
}

/// Decodes a static image or animated GIF into 65,536-byte RGB565-BE frame blocks.
pub fn load_media(
    path: &Path,
    width: u32,
    height: u32,
    fit: FitMode,
    max_frames: Option<usize>,
) -> Result<EncodedAnimation> {
    let raw = load_raw_frames(path)?;
    Ok(encode_raw_frames(&raw, width, height, None, fit, max_frames))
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
        assert!(block[PIXEL_BYTES..].iter().all(|&b| b == 0));
    }

    #[test]
    fn test_fit_modes_output_dimensions() {
        let src = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([200, 100, 50])));
        for mode in [FitMode::Contain, FitMode::Cover, FitMode::Stretch] {
            let out = fit_image(&src, DISPLAY_WIDTH, DISPLAY_HEIGHT, mode);
            assert_eq!(out.dimensions(), (DISPLAY_WIDTH, DISPLAY_HEIGHT));
        }
        let contained = fit_image(&src, DISPLAY_WIDTH, DISPLAY_HEIGHT, FitMode::Contain);
        assert_eq!(contained.get_pixel(0, 0), &Rgb([0, 0, 0]));
        assert_ne!(
            contained.get_pixel(DISPLAY_WIDTH / 2, DISPLAY_HEIGHT / 2),
            &Rgb([0, 0, 0])
        );
    }

    #[test]
    fn test_crop_rect_centered_aspect_and_resize() {
        let rect_square = CropRect::centered_aspect(400, 400, 240, 135);
        assert!((rect_square.w - 1.0).abs() < 1e-6);
        assert!((rect_square.h - (135.0 / 240.0)).abs() < 1e-6);
        assert!((rect_square.y - (1.0 - rect_square.h) * 0.5).abs() < 1e-6);

        let (px, py, pw, ph) = rect_square.to_pixel_rect(400, 400);
        assert_eq!(px, 0);
        assert_eq!(pw, 400);
        assert_eq!(ph, 225);
        assert_eq!(py, 88);

        let src = DynamicImage::ImageRgb8(RgbImage::from_pixel(400, 400, Rgb([10, 200, 30])));
        let out = crop_and_resize(&src, DISPLAY_WIDTH, DISPLAY_HEIGHT, Some(rect_square), FitMode::Contain);
        assert_eq!(out.dimensions(), (DISPLAY_WIDTH, DISPLAY_HEIGHT));
    }

    #[test]
    fn test_rgb565_quantize() {
        assert_eq!(rgb565_quantize(255, 255, 255), (255, 255, 255));
        assert_eq!(rgb565_quantize(0, 0, 0), (0, 0, 0));
        let (r, g, b) = rgb565_quantize(128, 128, 128);
        assert!((r as i16 - 128).abs() <= 8);
        assert!((g as i16 - 128).abs() <= 4);
        assert!((b as i16 - 128).abs() <= 8);
    }
}
