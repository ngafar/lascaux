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
const MAX_LAYERS: usize = 128;
const MAX_NAME_CHARS: usize = 1024;
const MAX_ARCHIVE_BYTES: usize = 512 * 1024 * 1024;
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;
const MAX_ENTRY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_TOTAL_PIXELS: u128 = 256_000_000;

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
    let width = document.width();
    let height = document.height();
    let stored: Vec<_> = document.stored_layers().collect();
    if stored.is_empty() || stored.len() > MAX_LAYERS {
        return Err(ProjectError::InvalidLayer);
    }
    let mut layers = Vec::with_capacity(stored.len());
    let mut pngs = Vec::with_capacity(stored.len());
    for layer in &stored {
        if layer.name.is_empty() || layer.name.chars().count() > MAX_NAME_CHARS {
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
    if manifest_bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err(ProjectError::TooLarge);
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
    Ok(cursor.into_inner())
}

pub fn document_from_project(bytes: &[u8]) -> Result<Document, ProjectError> {
    if bytes.len() > MAX_ARCHIVE_BYTES {
        return Err(ProjectError::TooLarge);
    }
    let mut archive = ZipArchive::new(Cursor::new(bytes)).map_err(|_| ProjectError::Malformed)?;
    if archive.is_empty() {
        return Err(ProjectError::Malformed);
    }
    if archive.len() > MAX_LAYERS + 1 {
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
        if size > MAX_ENTRY_BYTES || declared > MAX_UNCOMPRESSED_BYTES {
            return Err(ProjectError::TooLarge);
        }
        entries.push((index, name, size));
    }

    let manifest_index = entries
        .iter()
        .find(|(_, name, _)| name == "manifest.json")
        .map(|(index, _, size)| (*index, *size))
        .ok_or(ProjectError::Malformed)?;
    if manifest_index.1 > MAX_MANIFEST_BYTES {
        return Err(ProjectError::TooLarge);
    }
    let manifest_bytes = read_entry(&mut archive, manifest_index.0, manifest_index.1)?;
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
    if manifest.layers.len() > MAX_LAYERS {
        return Err(ProjectError::TooLarge);
    }
    let canvas_len = canvas(manifest.width, manifest.height)
        .map(|(_, _, len)| len)
        .map_err(canvas_error)?;
    let total_pixels = u128::from(manifest.width)
        * u128::from(manifest.height)
        * u128::try_from(manifest.layers.len()).map_err(|_| ProjectError::TooLarge)?;
    if total_pixels > MAX_TOTAL_PIXELS {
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
        if layer.name.is_empty() || layer.name.chars().count() > MAX_NAME_CHARS {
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
        let png = read_entry(&mut archive, index, size)?;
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
) -> Result<Vec<u8>, ProjectError> {
    let mut file = archive
        .by_index(index)
        .map_err(|_| ProjectError::Malformed)?;
    let cap = declared.min(MAX_ENTRY_BYTES);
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
