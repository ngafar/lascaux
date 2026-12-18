//! Image operations that transform every layer of a document.
//!
//! Each entry point takes a document, returns a new one, and leaves the input
//! unchanged. Layer ids, names, visibility, opacity, and stack order survive.

use crate::document::{Document, DocumentError, Rgba, canvas, pixel_offset, round_channel};

/// Returns a new document scaled to `width` by `height` with nearest-neighbor sampling.
///
/// Output pixel `(x, y)` reads the source pixel at
/// `(x * src_width / dst_width, y * src_height / dst_height)`,
/// with each product computed in `u64`.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
/// A side of 0 returns [`DocumentError::ZeroDimension`].
/// More than 64_000_000 pixels returns [`DocumentError::TooManyPixels`]
/// before a pixel buffer is allocated.
pub fn resize(document: &Document, width: u32, height: u32) -> Result<Document, DocumentError> {
    let (width, height, len) = canvas(width, height)?;
    let src_width = document.width();
    let src_height = document.height();
    Ok(document.map_layer_pixels(width, height, |pixels| {
        resize_pixels(
            pixels,
            src_width,
            src_height,
            width.get(),
            height.get(),
            len,
        )
    }))
}

/// Returns a new document rotated clockwise by `quarter_turns` quarter turns.
///
/// The count is taken modulo 4. Zero turns keep the pixels.
/// One turn swaps width with height and writes source `(x, y)` to `(old_height - 1 - y, x)`.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
pub fn rotate_clockwise(document: &Document, quarter_turns: u32) -> Document {
    let turns = quarter_turns % 4;
    if turns == 0 {
        return document.clone();
    }
    let (width, height) = document.dimensions();
    let src_width = width.get();
    let src_height = height.get();
    let (width, height) = if turns.is_multiple_of(2) {
        (width, height)
    } else {
        (height, width)
    };
    document.map_layer_pixels(width, height, |pixels| {
        rotate_pixels(pixels, src_width, src_height, turns)
    })
}

const MAX_BLUR_RADIUS: f32 = 65_536.0;
const MAX_BLUR_SAMPLES: u64 = 256_000_000;
const BLUR_PASSES: u64 = 2;

/// Returns a new document with every layer blurred by a Gaussian of `radius` pixels.
///
/// `NaN`, infinities, and negative values return [`DocumentError::InvalidRadius`].
/// A radius above 65_536, or more than 256_000_000 kernel samples across both
/// passes and every layer, returns [`DocumentError::ExcessiveBlur`] before a
/// buffer is allocated.
/// Radius 0 keeps the pixels. A positive radius uses `sigma = radius / 3`
/// and a normalized kernel of `ceil(radius)` pixels on each side. Samples past
/// the edge repeat the edge pixel.
/// Stored pixels are straight 8-bit channels. The blur filters those channel
/// numbers as stored, with no linear-light conversion.
/// It multiplies red, green, and blue by alpha. It blurs those products and
/// the alpha. It divides red, green, and blue by the blurred alpha. Output
/// alpha 0 is stored as transparent black, with every channel 0.
/// Each channel is rounded to the nearest `u8` and clamped to 0 through 255.
/// Layer ids, names, visibility, opacity, and stack order stay the same.
/// The input document is unchanged.
pub fn gaussian_blur(document: &Document, radius: f32) -> Result<Document, DocumentError> {
    if !(radius.is_finite() && radius >= 0.0) {
        return Err(DocumentError::InvalidRadius);
    }
    if radius == 0.0 {
        return Ok(document.clone());
    }
    ensure_blur_budget(document, radius)?;
    let weights = gaussian_weights(radius);
    let (width, height) = document.dimensions();
    let canvas_width = width.get();
    let canvas_height = height.get();
    Ok(document.map_layer_pixels(width, height, |pixels| {
        let horizontal = blur_horizontal(pixels, canvas_width, canvas_height, &weights);
        blur_vertical(&horizontal, canvas_width, canvas_height, &weights)
    }))
}

fn nearest_source(dst_coord: u32, src_extent: u32, dst_extent: u32) -> u32 {
    (u64::from(dst_coord) * u64::from(src_extent) / u64::from(dst_extent)) as u32
}

fn resize_pixels(
    src: &[Rgba],
    src_width: u32,
    src_height: u32,
    dst_width: u32,
    dst_height: u32,
    len: usize,
) -> Vec<Rgba> {
    let mut dst = Vec::with_capacity(len);
    for y in 0..dst_height {
        let src_y = nearest_source(y, src_height, dst_height);
        for x in 0..dst_width {
            let src_x = nearest_source(x, src_width, dst_width);
            dst.push(src[pixel_offset(src_width, src_x, src_y)]);
        }
    }
    debug_assert_eq!(dst.len(), len);
    dst
}

fn rotate_pixels(src: &[Rgba], src_width: u32, src_height: u32, turns: u32) -> Vec<Rgba> {
    debug_assert!(turns < 4);
    let (dst_width, dst_height) = if turns.is_multiple_of(2) {
        (src_width, src_height)
    } else {
        (src_height, src_width)
    };
    let mut dst = Vec::with_capacity(src.len());
    for y in 0..dst_height {
        for x in 0..dst_width {
            let (sx, sy) = match turns {
                1 => (y, src_height - 1 - x),
                2 => (src_width - 1 - x, src_height - 1 - y),
                3 => (src_width - 1 - y, x),
                _ => (x, y),
            };
            dst.push(src[pixel_offset(src_width, sx, sy)]);
        }
    }
    dst
}

fn ensure_blur_budget(document: &Document, radius: f32) -> Result<(), DocumentError> {
    if radius > MAX_BLUR_RADIUS {
        return Err(DocumentError::ExcessiveBlur);
    }
    let half = radius.ceil() as u64;
    let taps = half * 2 + 1;
    let (width, height) = document.dimensions();
    let layers = u64::try_from(document.stored_layers().count())
        .map_err(|_| DocumentError::ExcessiveBlur)?;
    let samples = u64::from(width.get())
        .checked_mul(u64::from(height.get()))
        .and_then(|pixels| pixels.checked_mul(layers))
        .and_then(|pixels| pixels.checked_mul(taps))
        .and_then(|pixels| pixels.checked_mul(BLUR_PASSES))
        .ok_or(DocumentError::ExcessiveBlur)?;
    if samples > MAX_BLUR_SAMPLES {
        return Err(DocumentError::ExcessiveBlur);
    }
    Ok(())
}

fn gaussian_weights(radius: f32) -> Vec<f32> {
    let half = radius.ceil() as usize;
    let sigma = radius / 3.0;
    let two_sigma_sq = 2.0 * sigma * sigma;
    let mut weights = Vec::with_capacity(half * 2 + 1);
    for k in -(half as i64)..=half as i64 {
        let weight = if two_sigma_sq > 0.0 {
            let distance = k as f32;
            (-distance * distance / two_sigma_sq).exp()
        } else if k == 0 {
            1.0
        } else {
            0.0
        };
        weights.push(weight);
    }
    let sum: f32 = weights.iter().sum();
    for weight in &mut weights {
        *weight /= sum;
    }
    weights
}

fn blur_horizontal(src: &[Rgba], width: u32, height: u32, weights: &[f32]) -> Vec<[f32; 4]> {
    let half = (weights.len() / 2) as i64;
    let mut dst = vec![[0.0; 4]; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = [0.0; 4];
            for (step, weight) in weights.iter().enumerate() {
                let k = step as i64 - half;
                let sx = clamp_to_extent(i64::from(x) + k, width);
                let sample = premultiplied_channels(src[pixel_offset(width, sx, y)]);
                for (channel, sample) in acc.iter_mut().zip(sample) {
                    *channel += sample * *weight;
                }
            }
            dst[pixel_offset(width, x, y)] = acc;
        }
    }
    dst
}

fn blur_vertical(src: &[[f32; 4]], width: u32, height: u32, weights: &[f32]) -> Vec<Rgba> {
    let half = (weights.len() / 2) as i64;
    let mut dst = vec![Rgba::TRANSPARENT; src.len()];
    for y in 0..height {
        for x in 0..width {
            let mut acc = [0.0; 4];
            for (step, weight) in weights.iter().enumerate() {
                let k = step as i64 - half;
                let sy = clamp_to_extent(i64::from(y) + k, height);
                let sample = src[pixel_offset(width, x, sy)];
                for (channel, sample) in acc.iter_mut().zip(sample) {
                    *channel += sample * *weight;
                }
            }
            dst[pixel_offset(width, x, y)] = straight_from_premultiplied(acc);
        }
    }
    dst
}

fn premultiplied_channels(pixel: Rgba) -> [f32; 4] {
    let coverage = f32::from(pixel.a) / 255.0;
    [
        f32::from(pixel.r) * coverage,
        f32::from(pixel.g) * coverage,
        f32::from(pixel.b) * coverage,
        f32::from(pixel.a),
    ]
}

fn straight_from_premultiplied(channels: [f32; 4]) -> Rgba {
    let alpha = round_channel(channels[3]);
    if alpha == 0 {
        return Rgba::TRANSPARENT;
    }
    let scale = 255.0 / channels[3];
    Rgba {
        r: round_channel(channels[0] * scale),
        g: round_channel(channels[1] * scale),
        b: round_channel(channels[2] * scale),
        a: alpha,
    }
}

fn clamp_to_extent(coord: i64, extent: u32) -> u32 {
    if coord <= 0 {
        0
    } else if coord >= i64::from(extent) {
        extent.saturating_sub(1)
    } else {
        coord as u32
    }
}
