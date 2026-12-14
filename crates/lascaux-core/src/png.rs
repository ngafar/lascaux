//! PNG bytes in and out. No paths.

use std::io::Cursor;

use image::codecs::png::{PngDecoder, PngEncoder};
use image::{DynamicImage, ExtendedColorType, ImageDecoder, ImageEncoder};

use crate::document::{Document, DocumentError, Opacity, Rgba, canvas};

const PNG_SIGNATURE: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];

/// Failure to open or export PNG bytes.
///
/// Variants are matched by kind. Decoder text is not part of the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PngError {
    #[error("png width and height must both be non-zero")]
    ZeroSide,
    #[error("png canvas exceeds 64_000_000 pixels")]
    TooManyPixels,
    #[error("png bytes are malformed")]
    MalformedBytes,
}

/// Opens a document from PNG bytes.
///
/// The result has one visible, fully opaque layer named `Layer 1`.
/// RGB, grayscale, and palette images become 8-bit RGBA.
/// A source without alpha uses alpha 255.
/// A width or height of 0 returns [`PngError::ZeroSide`].
/// More than 64_000_000 pixels returns [`PngError::TooManyPixels`]
/// before the document is built.
/// Other bytes that are not a PNG return [`PngError::MalformedBytes`].
pub fn document_from_png(bytes: &[u8]) -> Result<Document, PngError> {
    let (width, height, pixels) = raster_from_png(bytes)?;
    Document::from_rgba(width, height, pixels).map_err(size_error)
}

/// Decodes PNG bytes into 8-bit RGBA pixels.
///
/// RGB, grayscale, and palette images become 8-bit RGBA.
/// A source without alpha uses alpha 255.
/// A width or height of 0 returns [`PngError::ZeroSide`].
/// More than 64_000_000 pixels returns [`PngError::TooManyPixels`].
/// Other bytes that are not a PNG return [`PngError::MalformedBytes`].
pub fn raster_from_png(bytes: &[u8]) -> Result<(u32, u32, Vec<Rgba>), PngError> {
    let (width, height) = declared_size(bytes)?;
    checked_len(width, height)?;

    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(|_| PngError::MalformedBytes)?;
    let (width, height) = decoder.dimensions();
    let len = checked_len(width, height)?;

    let image = DynamicImage::from_decoder(decoder).map_err(|_| PngError::MalformedBytes)?;
    let rgba = image.into_rgba8();
    if rgba.width() != width || rgba.height() != height {
        return Err(PngError::MalformedBytes);
    }
    let raw = rgba.into_raw();
    let (chunks, rest) = raw.as_chunks::<4>();
    if !rest.is_empty() || chunks.len() != len {
        return Err(PngError::MalformedBytes);
    }
    let pixels = chunks
        .iter()
        .map(|chunk| Rgba {
            r: chunk[0],
            g: chunk[1],
            b: chunk[2],
            a: chunk[3],
        })
        .collect();
    Ok((width, height, pixels))
}

/// Whether opening a PNG of this document restores every layer.
///
/// [`document_from_png`] builds one visible, fully opaque layer named `Layer 1`
/// from the flattened pixels. A second layer, a hidden layer, another opacity,
/// or another name is not in that file.
pub fn png_preserves_layers(document: &Document) -> bool {
    let mut ids = document.layer_ids();
    let Some(id) = ids.next() else {
        return false;
    };
    if ids.next().is_some() {
        return false;
    }
    document.layer_name(id) == Ok("Layer 1")
        && document.is_visible(id) == Ok(true)
        && document.opacity(id) == Ok(Opacity::OPAQUE)
}

pub(crate) fn encode_rgba_png(
    width: u32,
    height: u32,
    pixels: &[Rgba],
) -> Result<Vec<u8>, PngError> {
    let len = checked_len(width, height)?;
    if pixels.len() != len {
        return Err(PngError::MalformedBytes);
    }
    let mut bytes = Vec::with_capacity(len * 4);
    for pixel in pixels {
        bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
    }
    let mut png = Vec::new();
    PngEncoder::new(&mut png)
        .write_image(&bytes, width, height, ExtendedColorType::Rgba8)
        .map_err(|_| PngError::MalformedBytes)?;
    Ok(png)
}

/// RGB, grayscale, and palette images are rejected so a missing alpha channel
/// cannot become opaque pixels.
pub(crate) fn decode_rgba_png(bytes: &[u8]) -> Result<(u32, u32, Vec<Rgba>), PngError> {
    let (declared_width, declared_height) = declared_size(bytes)?;
    checked_len(declared_width, declared_height)?;

    let decoder = PngDecoder::new(Cursor::new(bytes)).map_err(|_| PngError::MalformedBytes)?;
    if decoder.color_type() != image::ColorType::Rgba8 {
        return Err(PngError::MalformedBytes);
    }
    let (width, height) = decoder.dimensions();
    let len = checked_len(width, height)?;
    let image = DynamicImage::from_decoder(decoder).map_err(|_| PngError::MalformedBytes)?;
    let rgba = image.into_rgba8();
    if rgba.width() != width || rgba.height() != height {
        return Err(PngError::MalformedBytes);
    }
    let raw = rgba.into_raw();
    let (chunks, rest) = raw.as_chunks::<4>();
    if !rest.is_empty() || chunks.len() != len {
        return Err(PngError::MalformedBytes);
    }
    let pixels = chunks
        .iter()
        .map(|chunk| Rgba {
            r: chunk[0],
            g: chunk[1],
            b: chunk[2],
            a: chunk[3],
        })
        .collect();
    Ok((width, height, pixels))
}

/// Exports the document canvas as 8-bit RGBA PNG bytes.
///
/// Layers composite from bottom to top.
/// A layer that is not visible is skipped.
/// A visible layer is painted with source-over using that layer's opacity and each pixel's alpha.
/// One visible, fully opaque layer exports its pixels unchanged.
pub fn png_bytes(document: &Document) -> Result<Vec<u8>, PngError> {
    let width = document.width();
    let height = document.height();
    let pixels = document.composite_rgba8();
    let expected = u64::from(width) * u64::from(height) * 4;
    if pixels.len() as u64 != expected {
        return Err(PngError::MalformedBytes);
    }
    let mut bytes = Vec::new();
    PngEncoder::new(&mut bytes)
        .write_image(&pixels, width, height, ExtendedColorType::Rgba8)
        .map_err(|_| PngError::MalformedBytes)?;
    Ok(bytes)
}

fn declared_size(bytes: &[u8]) -> Result<(u32, u32), PngError> {
    let Some(header) = bytes.get(..24) else {
        return Err(PngError::MalformedBytes);
    };
    if header[0..8] != PNG_SIGNATURE {
        return Err(PngError::MalformedBytes);
    }
    let length = u32::from_be_bytes([header[8], header[9], header[10], header[11]]);
    if length != 13 || &header[12..16] != b"IHDR" {
        return Err(PngError::MalformedBytes);
    }
    let width = u32::from_be_bytes([header[16], header[17], header[18], header[19]]);
    let height = u32::from_be_bytes([header[20], header[21], header[22], header[23]]);
    Ok((width, height))
}

fn checked_len(width: u32, height: u32) -> Result<usize, PngError> {
    canvas(width, height)
        .map(|(_, _, len)| len)
        .map_err(size_error)
}

fn size_error(error: DocumentError) -> PngError {
    match error {
        DocumentError::ZeroDimension => PngError::ZeroSide,
        DocumentError::TooManyPixels => PngError::TooManyPixels,
        DocumentError::InvalidOpacity
        | DocumentError::InvalidRadius
        | DocumentError::ExcessiveBlur
        | DocumentError::MissingLayer
        | DocumentError::OutsideCanvas
        | DocumentError::LastLayer
        | DocumentError::EmptyName
        | DocumentError::LayerIndex
        | DocumentError::InvalidRaster
        | DocumentError::RasterOutsideCanvas
        | DocumentError::InvalidLayers => PngError::MalformedBytes,
    }
}
