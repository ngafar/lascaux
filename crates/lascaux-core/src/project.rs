use std::collections::HashSet;
use std::io::{Cursor, Read, Write};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

use crate::document::{Document, LayerId, Opacity, StoredDocumentError, StoredLayer, canvas};
use crate::png::{decode_rgba_png, encode_rgba_png};

const FORMAT_VERSION: u32 = 1;
const PIXEL_FORMAT: &str = "rgba8";

#[derive(Clone, Copy)]
struct Limits {
    max_layers: usize,
    max_name_chars: usize,
    max_archive_bytes: usize,
    max_manifest_bytes: u64,
    max_entry_bytes: u64,
    max_uncompressed_bytes: u64,
    max_total_pixels: u128,
}

const LIMITS: Limits = Limits {
    max_layers: 128,
    max_name_chars: 1024,
    max_archive_bytes: 512 * 1024 * 1024,
    max_manifest_bytes: 1024 * 1024,
    max_entry_bytes: 512 * 1024 * 1024,
    max_uncompressed_bytes: 1024 * 1024 * 1024,
    max_total_pixels: 256_000_000,
};

/// Variants are matched by kind. Archive text is not part of the kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ProjectError {
    #[error("unsupported project version")]
    UnsupportedVersion,
    #[error("malformed project")]
    Malformed,
    #[error("project is too large")]
    TooLarge,
    #[error("invalid project canvas")]
    InvalidCanvas,
    #[error("invalid project layer")]
    InvalidLayer,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    width: u32,
    height: u32,
    pixel_format: String,
    next_layer_id: u64,
    layers: Vec<ManifestLayer>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ManifestLayer {
    id: u64,
    name: String,
    visible: bool,
    opacity: f64,
    file: String,
}

/// Each layer is a lossless 8-bit RGBA PNG of that layer's pixels, including
/// color under a transparent pixel. The archive does not include undo history
/// or the viewport.
pub fn project_bytes(document: &Document) -> Result<Vec<u8>, ProjectError> {
    encode(document, &LIMITS)
}

fn encode(document: &Document, limits: &Limits) -> Result<Vec<u8>, ProjectError> {
    let width = document.width();
    let height = document.height();
    let stored: Vec<_> = document.stored_layers().collect();
    if stored.is_empty() {
        return Err(ProjectError::InvalidLayer);
    }
    if stored.len() > limits.max_layers {
        return Err(ProjectError::TooLarge);
    }
    let layer_count = u128::try_from(stored.len()).map_err(|_| ProjectError::TooLarge)?;
    let total_pixels = u128::from(width)
        .checked_mul(u128::from(height))
        .and_then(|area| area.checked_mul(layer_count))
        .ok_or(ProjectError::TooLarge)?;
    if total_pixels > limits.max_total_pixels {
        return Err(ProjectError::TooLarge);
    }
    let mut layers = Vec::with_capacity(stored.len());
    let mut pngs = Vec::with_capacity(stored.len());
    for layer in &stored {
        if layer.name.is_empty() || layer.name.chars().count() > limits.max_name_chars {
            return Err(ProjectError::InvalidLayer);
        }
        let file = layer_file(layer.id.raw());
        layers.push(ManifestLayer {
            id: layer.id.raw(),
            name: layer.name.to_string(),
            visible: layer.visible,
            opacity: f64::from(layer.opacity.value()),
            file: file.clone(),
        });
        let png =
            encode_rgba_png(width, height, layer.pixels).map_err(|_| ProjectError::Malformed)?;
        pngs.push((file, png));
    }
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        width,
        height,
        pixel_format: PIXEL_FORMAT.to_string(),
        next_layer_id: document.next_layer_id(),
        layers,
    };
    let manifest_bytes = serde_json::to_vec(&manifest).map_err(|_| ProjectError::Malformed)?;
    if manifest_bytes.len() as u64 > limits.max_manifest_bytes {
        return Err(ProjectError::TooLarge);
    }
    let mut uncompressed = 0u64;
    accept_entry(&mut uncompressed, manifest_bytes.len() as u64, limits)?;
    for (_, png) in &pngs {
        accept_entry(&mut uncompressed, png.len() as u64, limits)?;
    }

    let mut cursor = Cursor::new(Vec::new());
    let mut zip = ZipWriter::new(&mut cursor);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("manifest.json", options)
        .map_err(|_| ProjectError::Malformed)?;
    zip.write_all(&manifest_bytes)
        .map_err(|_| ProjectError::Malformed)?;
    for (file, png) in pngs {
        zip.start_file(file, options)
            .map_err(|_| ProjectError::Malformed)?;
        zip.write_all(&png).map_err(|_| ProjectError::Malformed)?;
    }
    zip.finish().map_err(|_| ProjectError::Malformed)?;
    let bytes = cursor.into_inner();
    if bytes.len() > limits.max_archive_bytes {
        return Err(ProjectError::TooLarge);
    }
    Ok(bytes)
}

fn accept_entry(total: &mut u64, len: u64, limits: &Limits) -> Result<(), ProjectError> {
    if len > limits.max_entry_bytes {
        return Err(ProjectError::TooLarge);
    }
    *total = total.checked_add(len).ok_or(ProjectError::TooLarge)?;
    if *total > limits.max_uncompressed_bytes {
        return Err(ProjectError::TooLarge);
    }
    Ok(())
}

pub fn document_from_project(bytes: &[u8]) -> Result<Document, ProjectError> {
    decode(bytes, &LIMITS)
}

fn decode(bytes: &[u8], limits: &Limits) -> Result<Document, ProjectError> {
    if bytes.len() > limits.max_archive_bytes {
        return Err(ProjectError::TooLarge);
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| ProjectError::Malformed)?;
    if archive.is_empty() {
        return Err(ProjectError::Malformed);
    }
    if archive.len() > limits.max_layers + 1 {
        return Err(ProjectError::TooLarge);
    }

    let mut entries = Vec::with_capacity(archive.len());
    let mut declared = 0u64;
    for index in 0..archive.len() {
        let file = archive
            .by_index(index)
            .map_err(|_| ProjectError::Malformed)?;
        let name = entry_name(&file)?;
        if file.encrypted() {
            return Err(ProjectError::Malformed);
        }
        let method = file.compression();
        if method != CompressionMethod::Stored && method != CompressionMethod::Deflated {
            return Err(ProjectError::Malformed);
        }
        let size = file.size();
        declared = declared.checked_add(size).ok_or(ProjectError::TooLarge)?;
        if size > limits.max_entry_bytes || declared > limits.max_uncompressed_bytes {
            return Err(ProjectError::TooLarge);
        }
        entries.push((index, name, size));
    }

    let manifest_index = entries
        .iter()
        .find(|(_, name, _)| name == "manifest.json")
        .map(|(index, _, size)| (*index, *size))
        .ok_or(ProjectError::Malformed)?;
    if manifest_index.1 > limits.max_manifest_bytes {
        return Err(ProjectError::TooLarge);
    }
    let manifest_bytes = read_entry(&mut archive, manifest_index.0, manifest_index.1, limits)?;
    let manifest: Manifest =
        serde_json::from_slice(&manifest_bytes).map_err(|_| ProjectError::Malformed)?;
    if manifest.format_version != FORMAT_VERSION {
        return Err(ProjectError::UnsupportedVersion);
    }
    if manifest.pixel_format != PIXEL_FORMAT {
        return Err(ProjectError::Malformed);
    }
    if manifest.layers.is_empty() {
        return Err(ProjectError::InvalidLayer);
    }
    if manifest.layers.len() > limits.max_layers {
        return Err(ProjectError::TooLarge);
    }
    let canvas_len = canvas(manifest.width, manifest.height)
        .map(|(_, _, len)| len)
        .map_err(canvas_error)?;
    let total_pixels = u128::from(manifest.width)
        * u128::from(manifest.height)
        * u128::try_from(manifest.layers.len()).map_err(|_| ProjectError::TooLarge)?;
    if total_pixels > limits.max_total_pixels {
        return Err(ProjectError::TooLarge);
    }

    let mut seen_ids = HashSet::new();
    let mut seen_files = HashSet::new();
    let mut wanted = HashSet::new();
    for layer in &manifest.layers {
        if !seen_ids.insert(layer.id) {
            return Err(ProjectError::InvalidLayer);
        }
        if layer.id >= manifest.next_layer_id {
            return Err(ProjectError::InvalidLayer);
        }
        if layer.name.is_empty() || layer.name.chars().count() > limits.max_name_chars {
            return Err(ProjectError::InvalidLayer);
        }
        if !layer.opacity.is_finite() || !(0.0..=1.0).contains(&layer.opacity) {
            return Err(ProjectError::InvalidLayer);
        }
        let expected = layer_file(layer.id);
        if layer.file != expected || !seen_files.insert(layer.file.clone()) {
            return Err(ProjectError::InvalidLayer);
        }
        wanted.insert(expected);
    }
    let names: HashSet<&str> = entries.iter().map(|(_, name, _)| name.as_str()).collect();
    if names.len() != entries.len() {
        return Err(ProjectError::Malformed);
    }
    if !names.contains("manifest.json") {
        return Err(ProjectError::Malformed);
    }
    for file in &wanted {
        if !names.contains(file.as_str()) {
            return Err(ProjectError::Malformed);
        }
    }
    if names.len() != wanted.len() + 1 {
        return Err(ProjectError::Malformed);
    }

    let mut stored = Vec::with_capacity(manifest.layers.len());
    for layer in manifest.layers {
        let (index, size) = entries
            .iter()
            .find(|(_, name, _)| name == &layer.file)
            .map(|(index, _, size)| (*index, *size))
            .ok_or(ProjectError::Malformed)?;
        let png = read_entry(&mut archive, index, size, limits)?;
        let (width, height, pixels) =
            decode_rgba_png(&png).map_err(|_| ProjectError::InvalidLayer)?;
        if width != manifest.width || height != manifest.height || pixels.len() != canvas_len {
            return Err(ProjectError::InvalidCanvas);
        }
        let opacity = Opacity::new(layer.opacity as f32).map_err(|_| ProjectError::InvalidLayer)?;
        stored.push(StoredLayer {
            id: LayerId::from_raw(layer.id),
            name: layer.name,
            visible: layer.visible,
            opacity,
            pixels,
        });
    }

    Document::from_stored(
        manifest.width,
        manifest.height,
        manifest.next_layer_id,
        stored,
    )
    .map_err(stored_error)
}

fn layer_file(id: u64) -> String {
    format!("layers/{id}.png")
}

fn entry_name(file: &zip::read::ZipFile<'_, Cursor<&[u8]>>) -> Result<String, ProjectError> {
    let name = file.name();
    if !name.is_ascii()
        || name.contains('\\')
        || name.contains("//")
        || name
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
    {
        return Err(ProjectError::Malformed);
    }
    Ok(name.to_string())
}

fn read_entry<R: Read + std::io::Seek>(
    archive: &mut ZipArchive<R>,
    index: usize,
    declared: u64,
    limits: &Limits,
) -> Result<Vec<u8>, ProjectError> {
    let mut file = archive
        .by_index(index)
        .map_err(|_| ProjectError::Malformed)?;
    let cap = declared.min(limits.max_entry_bytes);
    let mut limited = (&mut file).take(cap.saturating_add(1));
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| ProjectError::Malformed)?;
    if bytes.len() as u64 > cap {
        return Err(ProjectError::TooLarge);
    }
    if declared != bytes.len() as u64 {
        return Err(ProjectError::Malformed);
    }
    Ok(bytes)
}

fn canvas_error(error: crate::document::DocumentError) -> ProjectError {
    match error {
        crate::document::DocumentError::ZeroDimension
        | crate::document::DocumentError::TooManyPixels => ProjectError::InvalidCanvas,
        _ => ProjectError::Malformed,
    }
}

fn stored_error(error: StoredDocumentError) -> ProjectError {
    match error {
        StoredDocumentError::Canvas => ProjectError::InvalidCanvas,
        StoredDocumentError::Empty
        | StoredDocumentError::DuplicateId
        | StoredDocumentError::IdNotBelowHighWater
        | StoredDocumentError::EmptyName
        | StoredDocumentError::PixelCount => ProjectError::InvalidLayer,
    }
}

#[cfg(test)]
mod tests {
    use super::{LIMITS, Limits, decode, encode};
    use crate::document::Document;
    use crate::project::ProjectError;

    fn two_pixels() -> Document {
        let mut document = Document::new(1, 1).unwrap();
        document.add_layer();
        document
    }

    #[test]
    fn encoder_and_decoder_share_the_pixel_limit() {
        let document = two_pixels();
        let limits = Limits {
            max_total_pixels: 1,
            ..LIMITS
        };
        assert_eq!(encode(&document, &limits), Err(ProjectError::TooLarge));
        let bytes = encode(&document, &LIMITS).unwrap();
        assert!(matches!(
            decode(&bytes, &limits),
            Err(ProjectError::TooLarge)
        ));
        let opened = decode(&bytes, &LIMITS).unwrap();
        assert_eq!(opened.layer_ids().count(), 2);
    }

    #[test]
    fn encoder_and_decoder_share_the_archive_and_entry_limits() {
        let document = Document::new(1, 1).unwrap();
        let bytes = encode(&document, &LIMITS).unwrap();
        for limits in [
            Limits {
                max_archive_bytes: 1,
                ..LIMITS
            },
            Limits {
                max_entry_bytes: 1,
                ..LIMITS
            },
            Limits {
                max_uncompressed_bytes: 1,
                ..LIMITS
            },
            Limits {
                max_manifest_bytes: 1,
                ..LIMITS
            },
        ] {
            assert_eq!(encode(&document, &limits), Err(ProjectError::TooLarge));
            assert!(matches!(
                decode(&bytes, &limits),
                Err(ProjectError::TooLarge)
            ));
        }
    }

    #[test]
    fn a_project_at_the_pixel_limit_round_trips() {
        let document = two_pixels();
        let limits = Limits {
            max_total_pixels: 2,
            ..LIMITS
        };
        let bytes = encode(&document, &limits).unwrap();
        let opened = decode(&bytes, &limits).unwrap();
        assert_eq!(opened.layer_ids().count(), 2);
    }
}
