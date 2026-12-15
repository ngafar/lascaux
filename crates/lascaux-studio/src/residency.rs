//! Versioned studio snapshot.
//!
//! The snapshot is plain data: open documents, their sessions, the world, view
//! cameras, and the shared tools. It has no egui types, no textures, and no
//! gesture. Pixel buffers and masks are stored once per shared allocation.
//! A `.lascaux` project is a different file. This module does not know whether
//! the bytes live in a directory or in the browser.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use std::sync::Arc;

use lascaux_engine::{
    CoverageMask, Document, LayerId, Opacity, Rgba, Selection, SelectionMode, Session, SharedLayer,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use thiserror::Error;

use crate::objects::{BrushSpec, Catalog, ObjectError, ObjectType, StoredObject};
use crate::world::{World, WorldRecord};
use crate::{DocumentId, Studio};

/// Manifests this build writes. Version 1 is still read and gains artwork objects.
const FORMAT_VERSION: u32 = 2;
const READABLE_VERSIONS: &[u32] = &[1, 2];
const MAGIC: &[u8; 8] = b"LASCSTU1";
const MAX_NAME: usize = 4096;
const MAX_MANIFEST: usize = 32 * 1024 * 1024;
const MAX_BLOB: usize = 512 * 1024 * 1024;
const MAX_TOTAL: u64 = 2 * 1024 * 1024 * 1024;

/// Why a studio snapshot was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ResidencyError {
    #[error("unsupported studio version")]
    UnsupportedVersion,
    #[error("the studio file is damaged")]
    Corrupt,
    #[error("refusing to replace the studio with an empty write")]
    Empty,
    #[error("the studio is missing stored pixels")]
    MissingBlob,
    /// A newer checkpoint is already stored. Nothing was written.
    #[error("the studio store kept a newer checkpoint")]
    Stale { committed: u64 },
    /// Another process already owns this studio directory.
    #[error("another Lascaux window is using this studio")]
    Busy,
    #[error("{0}")]
    Message(String),
}

/// Where a document's external project file lives, if it has one.
///
/// A browser handle is not portable. The browser store keeps the handle beside
/// the snapshot and this value only records that one exists.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileAssociation {
    None,
    Path(String),
    Browser,
}

/// Names, the saved revision, and the file association for one open document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DocumentChrome {
    pub id: DocumentId,
    pub file_name: String,
    pub export_name: String,
    pub project_name: Option<String>,
    pub association: FileAssociation,
    pub saved_revision: u64,
    pub active_layer: u64,
}

/// Zoom and pan for one view. `fit` ignores the other fields.
#[derive(Clone, Debug, PartialEq)]
pub struct ViewChrome {
    pub view: u64,
    pub fit: bool,
    pub zoom: f32,
    pub center_x: f32,
    pub center_y: f32,
}

/// The shared tool, brush, and selection mode.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolChrome {
    pub tool: String,
    pub brush_size: f32,
    pub brush_color: [u8; 3],
    pub brush_opacity: f32,
    pub selection_mode: String,
}

/// Chrome that the window owns and the snapshot stores with the studio.
#[derive(Clone, Debug)]
pub struct StudioChrome {
    pub documents: Vec<DocumentChrome>,
    pub views: Vec<ViewChrome>,
    pub tools: ToolChrome,
}

/// A studio restored from a snapshot. Gesture, textures, and dialogs are absent.
#[derive(Debug)]
pub struct RestoredStudio {
    pub studio: Studio,
    pub world: World,
    pub chrome: StudioChrome,
    pub objects: Catalog,
}

/// Manifest plus the pixel and mask blobs it names.
#[derive(Clone, Debug)]
pub struct StudioImage {
    pub manifest: Vec<u8>,
    pub blobs: Vec<(String, Vec<u8>)>,
}

/// One write. `blobs` may omit hashes already stored.
#[derive(Clone, Debug)]
pub struct EncodedStudio {
    pub manifest: Vec<u8>,
    pub blobs: Vec<(String, Vec<u8>)>,
}

/// Reuses packed pixels when only the layout, the tools, or document names changed.
#[derive(Clone, Debug)]
pub struct CaptureCache {
    stamp: u64,
    art: Vec<CachedArt>,
    blobs: Vec<(String, Vec<u8>)>,
    sent: bool,
}

impl CaptureCache {
    /// The packed pixels were stored. Later layout writes can skip them.
    pub fn mark_sent(&mut self) {
        self.sent = true;
    }

    /// Whether the last capture's pixels were already handed to the live store.
    pub fn pixels_are_stored(&self) -> bool {
        self.sent
    }

    /// The store did not have those pixels. The next write sends them again.
    pub fn resend(&mut self) {
        self.sent = false;
    }

    /// The packed sessions are for this artwork stamp.
    pub fn covers(&self, art_stamp: u64) -> bool {
        self.stamp == art_stamp
    }
}

/// Packs the open studio. `art_stamp` stays the same when pixels and history did not change.
///
/// Names, the saved revision, the file association, and the active layer always
/// come from `chrome`. The cache holds only the packed sessions.
pub fn capture_studio(
    studio: &Studio,
    world: &World,
    chrome: &StudioChrome,
    objects: &Catalog,
    cache: &mut Option<CaptureCache>,
    art_stamp: u64,
    generation: u64,
) -> Result<EncodedStudio, ResidencyError> {
    let reused = cache
        .as_ref()
        .filter(|cached| cached.stamp == art_stamp)
        .and_then(|cached| stitch(&cached.art, chrome).ok().flatten())
        .map(|documents| {
            let cached = cache.as_ref().expect("cache matches the stamp");
            let blobs = if cached.sent {
                Vec::new()
            } else {
                cached.blobs.clone()
            };
            (documents, blobs)
        });
    objects.check_open(studio, world).map_err(object_error)?;
    let (documents, blobs) = if let Some(reused) = reused {
        reused
    } else {
        let packed = pack_documents(studio, chrome)?;
        *cache = Some(CaptureCache {
            stamp: art_stamp,
            art: packed.documents.iter().map(CachedArt::from).collect(),
            blobs: packed.blobs.clone(),
            sent: false,
        });
        (packed.documents, packed.blobs)
    };
    let manifest = Manifest {
        format_version: FORMAT_VERSION,
        generation,
        next_document_id: studio.next_document_id(),
        history_budget: studio.budget(),
        active_document: studio.active().map(|id| id.raw()),
        documents,
        world: world.record(),
        views: chrome
            .views
            .iter()
            .map(|view| ViewManifest {
                view: view.view,
                fit: view.fit,
                zoom: view.zoom,
                center_x: view.center_x,
                center_y: view.center_y,
            })
            .collect(),
        tools: ToolManifest {
            tool: chrome.tools.tool.clone(),
            brush_size: chrome.tools.brush_size,
            brush_color: chrome.tools.brush_color,
            brush_opacity: chrome.tools.brush_opacity,
            selection_mode: chrome.tools.selection_mode.clone(),
        },
        objects: objects_manifest(objects),
    };
    let bytes = serde_json::to_vec(&manifest).map_err(|_| ResidencyError::Corrupt)?;
    if bytes.is_empty() || bytes.len() > MAX_MANIFEST {
        return Err(ResidencyError::Corrupt);
    }
    Ok(EncodedStudio {
        manifest: bytes,
        blobs,
    })
}

/// Builds a studio from a snapshot. Failure leaves the caller holding the previous one.
pub fn restore_studio(image: &StudioImage) -> Result<RestoredStudio, ResidencyError> {
    let manifest = parse_manifest(&image.manifest)?;
    let blobs: HashMap<&str, &[u8]> = image
        .blobs
        .iter()
        .map(|(hash, bytes)| (hash.as_str(), bytes.as_slice()))
        .collect();
    for hash in manifest_hashes(&manifest) {
        let Some(bytes) = blobs.get(hash.as_str()) else {
            return Err(ResidencyError::MissingBlob);
        };
        if !blob_matches(&hash, bytes) {
            return Err(ResidencyError::Corrupt);
        }
    }
    let mut order = Vec::new();
    let mut sessions = BTreeMap::new();
    let mut documents = Vec::new();
    let mut pixels: HashMap<String, Arc<Vec<Rgba>>> = HashMap::new();
    let mut masks: HashMap<String, CoverageMask> = HashMap::new();
    for document in &manifest.documents {
        let session = unpack_session(document, &blobs, &mut pixels, &mut masks)?;
        let id = DocumentId::from_raw(document.id);
        order.push(id);
        sessions.insert(id, session);
        documents.push(DocumentChrome {
            id,
            file_name: document.file_name.clone(),
            export_name: document.export_name.clone(),
            project_name: document.project_name.clone(),
            association: association_from(&document.association)?,
            saved_revision: document.saved_revision,
            active_layer: document.active_layer,
        });
    }
    let active = manifest.active_document.map(DocumentId::from_raw);
    let studio = Studio::from_restored(
        manifest.next_document_id,
        manifest.history_budget,
        order,
        active,
        sessions,
    );
    let world = World::from_record(manifest.world.clone()).map_err(ResidencyError::Message)?;
    let objects = restore_objects(&manifest, &studio, &world)?;
    let views = manifest
        .views
        .into_iter()
        .map(|view| ViewChrome {
            view: view.view,
            fit: view.fit,
            zoom: view.zoom,
            center_x: view.center_x,
            center_y: view.center_y,
        })
        .collect();
    Ok(RestoredStudio {
        studio,
        world,
        chrome: StudioChrome {
            documents,
            views,
            tools: ToolChrome {
                tool: manifest.tools.tool,
                brush_size: manifest.tools.brush_size,
                brush_color: manifest.tools.brush_color,
                brush_opacity: manifest.tools.brush_opacity,
                selection_mode: manifest.tools.selection_mode,
            },
        },
        objects,
    })
}

/// One portable file. It does not include browser file handles.
pub fn to_portable(image: &StudioImage) -> Result<Vec<u8>, ResidencyError> {
    if image.manifest.is_empty() {
        return Err(ResidencyError::Empty);
    }
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    write_u32(&mut out, image.manifest.len() as u32);
    out.extend_from_slice(&image.manifest);
    write_u32(&mut out, image.blobs.len() as u32);
    for (hash, bytes) in &image.blobs {
        if hash.len() != 64 {
            return Err(ResidencyError::Corrupt);
        }
        out.push(64);
        out.extend_from_slice(hash.as_bytes());
        write_u64(&mut out, bytes.len() as u64);
        out.extend_from_slice(bytes);
    }
    Ok(out)
}

/// Reads a portable studio file. A damaged file does not produce a studio.
pub fn from_portable(bytes: &[u8]) -> Result<StudioImage, ResidencyError> {
    if bytes.len() < 8 + 4 || &bytes[..8] != MAGIC {
        return Err(ResidencyError::Corrupt);
    }
    let mut cursor = 8;
    let manifest_len = read_u32(bytes, &mut cursor)? as usize;
    if manifest_len == 0 || manifest_len > MAX_MANIFEST || cursor + manifest_len > bytes.len() {
        return Err(ResidencyError::Corrupt);
    }
    let manifest = bytes[cursor..cursor + manifest_len].to_vec();
    cursor += manifest_len;
    let count = read_u32(bytes, &mut cursor)? as usize;
    let mut blobs = Vec::with_capacity(count);
    let mut total = manifest.len() as u64;
    for _ in 0..count {
        if cursor >= bytes.len() {
            return Err(ResidencyError::Corrupt);
        }
        let hash_len = bytes[cursor] as usize;
        cursor += 1;
        if hash_len != 64 || cursor + hash_len > bytes.len() {
            return Err(ResidencyError::Corrupt);
        }
        let hash = std::str::from_utf8(&bytes[cursor..cursor + hash_len])
            .map_err(|_| ResidencyError::Corrupt)?
            .to_string();
        cursor += hash_len;
        let len = read_u64(bytes, &mut cursor)? as usize;
        if len > MAX_BLOB || cursor + len > bytes.len() {
            return Err(ResidencyError::Corrupt);
        }
        total = total
            .checked_add(len as u64)
            .ok_or(ResidencyError::Corrupt)?;
        if total > MAX_TOTAL {
            return Err(ResidencyError::Corrupt);
        }
        blobs.push((hash, bytes[cursor..cursor + len].to_vec()));
        cursor += len;
    }
    if cursor != bytes.len() {
        return Err(ResidencyError::Corrupt);
    }
    let image = StudioImage { manifest, blobs };
    restore_studio(&image)?;
    Ok(image)
}

struct PackedDocuments {
    documents: Vec<DocumentManifest>,
    blobs: Vec<(String, Vec<u8>)>,
}

fn pack_documents(
    studio: &Studio,
    chrome: &StudioChrome,
) -> Result<PackedDocuments, ResidencyError> {
    let mut by_id: BTreeMap<u64, &DocumentChrome> = BTreeMap::new();
    for document in &chrome.documents {
        if by_id.insert(document.id.raw(), document).is_some() {
            return Err(ResidencyError::Corrupt);
        }
    }
    let ids: Vec<_> = studio.documents().collect();
    if ids.len() != by_id.len() {
        return Err(ResidencyError::Corrupt);
    }
    let mut buffers: HashMap<usize, String> = HashMap::new();
    let mut masks: HashMap<usize, String> = HashMap::new();
    let mut blobs: Vec<(String, Vec<u8>)> = Vec::new();
    let mut seen_hash = BTreeSet::new();
    let mut documents = Vec::new();
    for id in ids {
        let Some(meta) = by_id.get(&id.raw()) else {
            return Err(ResidencyError::Corrupt);
        };
        check_name(&meta.file_name)?;
        check_name(&meta.export_name)?;
        if let Some(name) = &meta.project_name {
            check_name(name)?;
        }
        if let FileAssociation::Path(path) = &meta.association {
            check_name(path)?;
        }
        let snapshot = studio
            .session(id)
            .map_err(|_| ResidencyError::Corrupt)?
            .capture();
        let current = pack_state(
            &snapshot.current,
            &mut buffers,
            &mut masks,
            &mut blobs,
            &mut seen_hash,
        )?;
        if !snapshot
            .current
            .document
            .layer_ids()
            .any(|layer| layer.raw() == meta.active_layer)
        {
            return Err(ResidencyError::Corrupt);
        }
        let undo = snapshot
            .undo
            .iter()
            .map(|state| pack_state(state, &mut buffers, &mut masks, &mut blobs, &mut seen_hash))
            .collect::<Result<Vec<_>, _>>()?;
        let redo = snapshot
            .redo
            .iter()
            .map(|state| pack_state(state, &mut buffers, &mut masks, &mut blobs, &mut seen_hash))
            .collect::<Result<Vec<_>, _>>()?;
        documents.push(DocumentManifest {
            id: id.raw(),
            file_name: meta.file_name.clone(),
            export_name: meta.export_name.clone(),
            project_name: meta.project_name.clone(),
            association: association_record(&meta.association),
            saved_revision: meta.saved_revision,
            active_layer: meta.active_layer,
            history_budget: snapshot.history_budget,
            next_revision: snapshot.next_revision,
            current,
            undo,
            redo,
        });
    }
    Ok(PackedDocuments { documents, blobs })
}

/// Artwork from an earlier capture. Names and the active layer are applied later.
#[derive(Clone, Debug)]
struct CachedArt {
    id: u64,
    history_budget: u64,
    next_revision: u64,
    current: StateManifest,
    undo: Vec<StateManifest>,
    redo: Vec<StateManifest>,
}

impl CachedArt {
    fn from(document: &DocumentManifest) -> Self {
        Self {
            id: document.id,
            history_budget: document.history_budget,
            next_revision: document.next_revision,
            current: document.current.clone(),
            undo: document.undo.clone(),
            redo: document.redo.clone(),
        }
    }
}

/// `Ok(None)` means the cached sessions are not the documents in `chrome`.
fn stitch(
    art: &[CachedArt],
    chrome: &StudioChrome,
) -> Result<Option<Vec<DocumentManifest>>, ResidencyError> {
    if art.len() != chrome.documents.len() {
        return Ok(None);
    }
    let mut seen = BTreeSet::new();
    let mut documents = Vec::new();
    for cached in art {
        let Some(meta) = chrome
            .documents
            .iter()
            .find(|document| document.id.raw() == cached.id)
        else {
            return Ok(None);
        };
        if !seen.insert(cached.id) {
            return Ok(None);
        }
        if !cached
            .current
            .layers
            .iter()
            .any(|layer| layer.id == meta.active_layer)
        {
            return Ok(None);
        }
        check_name(&meta.file_name)?;
        check_name(&meta.export_name)?;
        if let Some(name) = &meta.project_name {
            check_name(name)?;
        }
        if let FileAssociation::Path(path) = &meta.association {
            check_name(path)?;
        }
        documents.push(DocumentManifest {
            id: cached.id,
            file_name: meta.file_name.clone(),
            export_name: meta.export_name.clone(),
            project_name: meta.project_name.clone(),
            association: association_record(&meta.association),
            saved_revision: meta.saved_revision,
            active_layer: meta.active_layer,
            history_budget: cached.history_budget,
            next_revision: cached.next_revision,
            current: cached.current.clone(),
            undo: cached.undo.clone(),
            redo: cached.redo.clone(),
        });
    }
    if seen.len() != chrome.documents.len() {
        return Ok(None);
    }
    Ok(Some(documents))
}

/// Hashes named by a manifest. A manifest that does not parse returns the error.
pub fn referenced_blobs(manifest: &[u8]) -> Result<BTreeSet<String>, ResidencyError> {
    Ok(manifest_hashes(&parse_manifest(manifest)?))
}

/// The generation stored in a checkpoint. A snapshot from before generations reads as 0.
pub fn checkpoint_generation(manifest: &[u8]) -> Result<u64, ResidencyError> {
    Ok(parse_manifest(manifest)?.generation)
}

/// Whether `bytes` are the blob named by `hash`.
pub fn blob_matches(hash: &str, bytes: &[u8]) -> bool {
    hex_encode(&Sha256::digest(bytes)) == hash
}

fn pack_state(
    state: &lascaux_engine::StateSnapshot,
    buffers: &mut HashMap<usize, String>,
    masks: &mut HashMap<usize, String>,
    blobs: &mut Vec<(String, Vec<u8>)>,
    seen_hash: &mut BTreeSet<String>,
) -> Result<StateManifest, ResidencyError> {
    let mut layers = Vec::new();
    let width = state.document.width();
    let height = state.document.height();
    let next_layer = state.document.next_layer_id();
    for layer in state.document.layer_shares() {
        let hash = intern_pixels(layer.pixels, layer.buffer, buffers, blobs, seen_hash)?;
        layers.push(LayerManifest {
            id: layer.id.raw(),
            name: layer.name.to_string(),
            visible: layer.visible,
            opacity: layer.opacity.value(),
            pixels: hash,
        });
    }
    let selection = match &state.selection {
        Selection::Inactive => SelectionManifest::inactive(),
        Selection::Active(mask) => {
            let hash = intern_mask(mask, masks, blobs, seen_hash)?;
            SelectionManifest {
                active: true,
                width: mask.width(),
                height: mask.height(),
                mask: Some(hash),
            }
        }
    };
    Ok(StateManifest {
        revision: state.revision,
        width,
        height,
        next_layer_id: next_layer,
        layers,
        selection,
    })
}

fn intern_pixels(
    pixels: &[Rgba],
    buffer: usize,
    buffers: &mut HashMap<usize, String>,
    blobs: &mut Vec<(String, Vec<u8>)>,
    seen_hash: &mut BTreeSet<String>,
) -> Result<String, ResidencyError> {
    if let Some(hash) = buffers.get(&buffer) {
        return Ok(hash.clone());
    }
    let mut bytes = Vec::with_capacity(pixels.len().saturating_mul(4));
    for pixel in pixels {
        bytes.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
    }
    let hash = intern_bytes(&bytes, blobs, seen_hash)?;
    buffers.insert(buffer, hash.clone());
    Ok(hash)
}

fn intern_mask(
    mask: &CoverageMask,
    masks: &mut HashMap<usize, String>,
    blobs: &mut Vec<(String, Vec<u8>)>,
    seen_hash: &mut BTreeSet<String>,
) -> Result<String, ResidencyError> {
    let buffer = mask.allocation();
    if let Some(hash) = masks.get(&buffer) {
        return Ok(hash.clone());
    }
    let hash = intern_bytes(mask.samples(), blobs, seen_hash)?;
    masks.insert(buffer, hash.clone());
    Ok(hash)
}

fn intern_bytes(
    bytes: &[u8],
    blobs: &mut Vec<(String, Vec<u8>)>,
    seen_hash: &mut BTreeSet<String>,
) -> Result<String, ResidencyError> {
    if bytes.len() > MAX_BLOB {
        return Err(ResidencyError::Corrupt);
    }
    let hash = hex_encode(&Sha256::digest(bytes));
    if seen_hash.insert(hash.clone()) {
        blobs.push((hash.clone(), bytes.to_vec()));
    }
    Ok(hash)
}

fn unpack_session(
    document: &DocumentManifest,
    blobs: &HashMap<&str, &[u8]>,
    pixels: &mut HashMap<String, Arc<Vec<Rgba>>>,
    masks: &mut HashMap<String, CoverageMask>,
) -> Result<Session, ResidencyError> {
    let current = unpack_state(&document.current, blobs, pixels, masks)?;
    let undo = document
        .undo
        .iter()
        .map(|state| unpack_state(state, blobs, pixels, masks))
        .collect::<Result<Vec<_>, _>>()?;
    let redo = document
        .redo
        .iter()
        .map(|state| unpack_state(state, blobs, pixels, masks))
        .collect::<Result<Vec<_>, _>>()?;
    if !current
        .document
        .layer_ids()
        .any(|layer| layer.raw() == document.active_layer)
    {
        return Err(ResidencyError::Corrupt);
    }
    Ok(Session::restore(lascaux_engine::SessionSnapshot {
        history_budget: document.history_budget,
        next_revision: document.next_revision,
        current,
        undo,
        redo,
    }))
}

fn unpack_state(
    state: &StateManifest,
    blobs: &HashMap<&str, &[u8]>,
    pixels: &mut HashMap<String, Arc<Vec<Rgba>>>,
    masks: &mut HashMap<String, CoverageMask>,
) -> Result<lascaux_engine::StateSnapshot, ResidencyError> {
    let mut layers = Vec::new();
    for layer in &state.layers {
        let samples = rgba_blob(blobs, pixels, &layer.pixels)?;
        let opacity = Opacity::new(layer.opacity).map_err(|_| ResidencyError::Corrupt)?;
        layers.push(SharedLayer {
            id: LayerId::from_raw(layer.id),
            name: layer.name.clone(),
            visible: layer.visible,
            opacity,
            pixels: samples,
        });
    }
    let document =
        Document::from_shared_layers(state.width, state.height, state.next_layer_id, layers)
            .map_err(|_| ResidencyError::Corrupt)?;
    let selection = if !state.selection.active {
        Selection::Inactive
    } else {
        let hash = state
            .selection
            .mask
            .as_deref()
            .ok_or(ResidencyError::Corrupt)?;
        let mask = mask_blob(
            blobs,
            masks,
            hash,
            state.selection.width,
            state.selection.height,
        )?;
        Selection::Active(mask)
    };
    Ok(lascaux_engine::StateSnapshot {
        revision: state.revision,
        document,
        selection,
    })
}

fn rgba_blob(
    blobs: &HashMap<&str, &[u8]>,
    pixels: &mut HashMap<String, Arc<Vec<Rgba>>>,
    hash: &str,
) -> Result<Arc<Vec<Rgba>>, ResidencyError> {
    if let Some(stored) = pixels.get(hash) {
        return Ok(Arc::clone(stored));
    }
    let bytes = blobs.get(hash).ok_or(ResidencyError::MissingBlob)?;
    if bytes.len() % 4 != 0 {
        return Err(ResidencyError::Corrupt);
    }
    let samples = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|chunk| Rgba {
            r: chunk[0],
            g: chunk[1],
            b: chunk[2],
            a: chunk[3],
        })
        .collect();
    let stored = Arc::new(samples);
    pixels.insert(hash.to_string(), Arc::clone(&stored));
    Ok(stored)
}

fn mask_blob(
    blobs: &HashMap<&str, &[u8]>,
    masks: &mut HashMap<String, CoverageMask>,
    hash: &str,
    width: u32,
    height: u32,
) -> Result<CoverageMask, ResidencyError> {
    if let Some(mask) = masks.get(hash) {
        if mask.width() != width || mask.height() != height {
            return Err(ResidencyError::Corrupt);
        }
        return Ok(mask.clone());
    }
    let bytes = blobs.get(hash).ok_or(ResidencyError::MissingBlob)?;
    let mask = CoverageMask::try_from_samples(width, height, bytes)
        .map_err(|_| ResidencyError::Corrupt)?;
    masks.insert(hash.to_string(), mask.clone());
    Ok(mask)
}

fn parse_manifest(bytes: &[u8]) -> Result<Manifest, ResidencyError> {
    if bytes.is_empty() || bytes.len() > MAX_MANIFEST {
        return Err(ResidencyError::Corrupt);
    }
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|_| ResidencyError::Corrupt)?;
    let version = value
        .get("format_version")
        .and_then(|version| version.as_u64())
        .ok_or(ResidencyError::Corrupt)?;
    let version = u32::try_from(version).map_err(|_| ResidencyError::UnsupportedVersion)?;
    if !READABLE_VERSIONS.contains(&version) {
        return Err(ResidencyError::UnsupportedVersion);
    }
    let manifest: Manifest = serde_json::from_value(value).map_err(|_| ResidencyError::Corrupt)?;
    validate_manifest(&manifest)?;
    Ok(manifest)
}

fn validate_manifest(manifest: &Manifest) -> Result<(), ResidencyError> {
    if manifest.next_document_id == 0 {
        return Err(ResidencyError::Corrupt);
    }
    if !tool_name(&manifest.tools.tool) || !mode_name(&manifest.tools.selection_mode) {
        return Err(ResidencyError::Corrupt);
    }
    if !manifest.tools.brush_size.is_finite()
        || !(1.0..=8192.0).contains(&manifest.tools.brush_size)
        || !manifest.tools.brush_opacity.is_finite()
        || !(0.0..=1.0).contains(&manifest.tools.brush_opacity)
    {
        return Err(ResidencyError::Corrupt);
    }
    let mut ids = BTreeSet::new();
    for document in &manifest.documents {
        if document.id == 0 || document.id >= manifest.next_document_id || !ids.insert(document.id)
        {
            return Err(ResidencyError::Corrupt);
        }
        check_name(&document.file_name)?;
        check_name(&document.export_name)?;
        if let Some(name) = &document.project_name {
            check_name(name)?;
        }
        association_from(&document.association)?;
        if document.next_revision == 0 {
            return Err(ResidencyError::Corrupt);
        }
    }
    if manifest
        .active_document
        .is_some_and(|id| !ids.contains(&id))
    {
        return Err(ResidencyError::Corrupt);
    }
    for view in &manifest.views {
        if view.view == 0
            || !view.zoom.is_finite()
            || !view.center_x.is_finite()
            || !view.center_y.is_finite()
        {
            return Err(ResidencyError::Corrupt);
        }
        if !view.fit && view.zoom <= 0.0 {
            return Err(ResidencyError::Corrupt);
        }
    }
    Ok(())
}

fn manifest_hashes(manifest: &Manifest) -> BTreeSet<String> {
    let mut hashes = BTreeSet::new();
    for document in &manifest.documents {
        for state in document
            .undo
            .iter()
            .chain(document.redo.iter())
            .chain(std::iter::once(&document.current))
        {
            for layer in &state.layers {
                hashes.insert(layer.pixels.clone());
            }
            if let Some(mask) = &state.selection.mask {
                hashes.insert(mask.clone());
            }
        }
    }
    hashes
}

fn check_name(name: &str) -> Result<(), ResidencyError> {
    if name.is_empty() || name.chars().count() > MAX_NAME {
        return Err(ResidencyError::Corrupt);
    }
    Ok(())
}

fn tool_name(name: &str) -> bool {
    matches!(
        name,
        "hand" | "zoom" | "brush" | "eraser" | "marquee" | "lasso"
    )
}

fn mode_name(name: &str) -> bool {
    matches!(name, "replace" | "add" | "subtract" | "intersect")
}

fn objects_manifest(catalog: &Catalog) -> ObjectsManifest {
    ObjectsManifest {
        next_id: catalog.next_id(),
        items: catalog
            .to_stored()
            .into_iter()
            .map(|object| ObjectItemManifest {
                id: object.id,
                kind: match object.kind {
                    ObjectType::Artwork => "artwork".to_string(),
                    ObjectType::Brush => "brush".to_string(),
                },
                name: object.name,
                document: object.document,
                view: object.view,
                size: object.brush.map(|brush| brush.size),
                color: object.brush.map(|brush| brush.color),
                opacity: object.brush.map(|brush| brush.opacity),
            })
            .collect(),
    }
}

fn restore_objects(
    manifest: &Manifest,
    studio: &Studio,
    world: &World,
) -> Result<Catalog, ResidencyError> {
    if manifest.format_version == 1 {
        let names = manifest
            .documents
            .iter()
            .map(|document| {
                (
                    DocumentId::from_raw(document.id),
                    document.file_name.clone(),
                )
            })
            .collect::<Vec<_>>();
        let mut catalog = Catalog::artwork_for_documents(studio, &names).map_err(object_error)?;
        catalog.bind_open_views(world);
        return Ok(catalog);
    }
    let mut items = Vec::with_capacity(manifest.objects.items.len());
    for item in &manifest.objects.items {
        let kind = match item.kind.as_str() {
            "artwork" => ObjectType::Artwork,
            "brush" => ObjectType::Brush,
            _ => return Err(ResidencyError::Corrupt),
        };
        let brush = match (item.size, item.color, item.opacity) {
            (None, None, None) => None,
            (Some(size), Some(color), Some(opacity)) => Some(BrushSpec {
                size,
                color,
                opacity,
            }),
            _ => return Err(ResidencyError::Corrupt),
        };
        items.push(StoredObject {
            id: item.id,
            kind,
            name: item.name.clone(),
            document: item.document,
            view: item.view,
            brush,
        });
    }
    let catalog = Catalog::from_stored(manifest.objects.next_id, items).map_err(object_error)?;
    catalog.check_open(studio, world).map_err(object_error)?;
    Ok(catalog)
}

fn object_error(error: ObjectError) -> ResidencyError {
    ResidencyError::Message(error.to_string())
}

fn association_record(association: &FileAssociation) -> AssociationManifest {
    match association {
        FileAssociation::None => AssociationManifest {
            kind: "none".to_string(),
            path: None,
        },
        FileAssociation::Path(path) => AssociationManifest {
            kind: "path".to_string(),
            path: Some(path.clone()),
        },
        FileAssociation::Browser => AssociationManifest {
            kind: "browser".to_string(),
            path: None,
        },
    }
}

fn association_from(association: &AssociationManifest) -> Result<FileAssociation, ResidencyError> {
    match association.kind.as_str() {
        "none" if association.path.is_none() => Ok(FileAssociation::None),
        "path" => {
            let path = association.path.as_deref().ok_or(ResidencyError::Corrupt)?;
            check_name(path)?;
            Ok(FileAssociation::Path(path.to_string()))
        }
        "browser" if association.path.is_none() => Ok(FileAssociation::Browser),
        _ => Err(ResidencyError::Corrupt),
    }
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0xf) as usize] as char);
    }
    out
}

fn write_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn write_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn read_u32(bytes: &[u8], cursor: &mut usize) -> Result<u32, ResidencyError> {
    if *cursor + 4 > bytes.len() {
        return Err(ResidencyError::Corrupt);
    }
    let mut buf = [0u8; 4];
    buf.copy_from_slice(&bytes[*cursor..*cursor + 4]);
    let value = u32::from_le_bytes(buf);
    *cursor += 4;
    Ok(value)
}

fn read_u64(bytes: &[u8], cursor: &mut usize) -> Result<u64, ResidencyError> {
    if *cursor + 8 > bytes.len() {
        return Err(ResidencyError::Corrupt);
    }
    let mut buf = [0u8; 8];
    buf.copy_from_slice(&bytes[*cursor..*cursor + 8]);
    let value = u64::from_le_bytes(buf);
    *cursor += 8;
    Ok(value)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    format_version: u32,
    /// High-water mark for this checkpoint. Older snapshots omit it and read as 0.
    #[serde(default)]
    generation: u64,
    next_document_id: u64,
    history_budget: u64,
    active_document: Option<u64>,
    documents: Vec<DocumentManifest>,
    world: WorldRecord,
    views: Vec<ViewManifest>,
    tools: ToolManifest,
    /// Absent on a version 1 snapshot. Those documents become artwork on restore.
    #[serde(default)]
    objects: ObjectsManifest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DocumentManifest {
    id: u64,
    file_name: String,
    export_name: String,
    project_name: Option<String>,
    association: AssociationManifest,
    saved_revision: u64,
    active_layer: u64,
    history_budget: u64,
    next_revision: u64,
    current: StateManifest,
    undo: Vec<StateManifest>,
    redo: Vec<StateManifest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StateManifest {
    revision: u64,
    width: u32,
    height: u32,
    next_layer_id: u64,
    layers: Vec<LayerManifest>,
    selection: SelectionManifest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct LayerManifest {
    id: u64,
    name: String,
    visible: bool,
    opacity: f32,
    pixels: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectionManifest {
    active: bool,
    width: u32,
    height: u32,
    mask: Option<String>,
}

impl SelectionManifest {
    fn inactive() -> Self {
        Self {
            active: false,
            width: 0,
            height: 0,
            mask: None,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ViewManifest {
    view: u64,
    fit: bool,
    zoom: f32,
    center_x: f32,
    center_y: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ToolManifest {
    tool: String,
    brush_size: f32,
    brush_color: [u8; 3],
    brush_opacity: f32,
    selection_mode: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectsManifest {
    #[serde(default = "default_object_id")]
    next_id: u64,
    #[serde(default)]
    items: Vec<ObjectItemManifest>,
}

impl Default for ObjectsManifest {
    fn default() -> Self {
        Self {
            next_id: default_object_id(),
            items: Vec::new(),
        }
    }
}

fn default_object_id() -> u64 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ObjectItemManifest {
    id: u64,
    kind: String,
    name: String,
    #[serde(default)]
    document: Option<u64>,
    #[serde(default)]
    view: Option<u64>,
    #[serde(default)]
    size: Option<f32>,
    #[serde(default)]
    color: Option<[u8; 3]>,
    #[serde(default)]
    opacity: Option<f32>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AssociationManifest {
    kind: String,
    path: Option<String>,
}

/// Maps a selection mode onto the snapshot's name.
pub fn mode_label(mode: SelectionMode) -> &'static str {
    match mode {
        SelectionMode::Replace => "replace",
        SelectionMode::Add => "add",
        SelectionMode::Subtract => "subtract",
        SelectionMode::Intersect => "intersect",
    }
}

/// A directory of `manifest.json` and content-addressed blobs.
///
/// A write lands in `manifest.json.next`. The current manifest becomes
/// `manifest.json.bak` only when its pixels still match the manifest, then the
/// new manifest takes its place. A failed or empty write leaves the previous
/// manifest in place. Blob cleanup stays inside the same lock as the commit.
/// A lock file also keeps a second process from deleting blobs this one is writing.
#[cfg(not(target_arch = "wasm32"))]
pub struct DirectoryStore {
    root: std::path::PathBuf,
    committed: std::sync::Mutex<u64>,
    /// Blob names verified in this process, with the mtime we checked.
    /// A later save reuses a blob only when that mtime is unchanged.
    trusted: std::sync::Mutex<BTreeMap<String, std::time::SystemTime>>,
    /// Held for the life of the process that is allowed to write.
    writer: std::sync::Mutex<Option<DirectoryLock>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl DirectoryStore {
    pub fn new(root: impl Into<std::path::PathBuf>) -> Self {
        Self {
            root: root.into(),
            committed: std::sync::Mutex::new(0),
            trusted: std::sync::Mutex::new(BTreeMap::new()),
            writer: std::sync::Mutex::new(None),
        }
    }

    /// One process writes the studio. A second process gets [`ResidencyError::Busy`].
    pub fn acquire(&self) -> Result<(), ResidencyError> {
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| ResidencyError::Message("studio store lock is poisoned".to_string()))?;
        if writer.is_some() {
            return Ok(());
        }
        *writer = Some(try_exclusive_lock(&self.root)?);
        Ok(())
    }

    pub fn is_writer(&self) -> bool {
        self.writer
            .lock()
            .map(|writer| writer.is_some())
            .unwrap_or(false)
    }

    pub fn load(&self) -> Result<Option<StudioImage>, ResidencyError> {
        if !self.root.exists() {
            return Ok(None);
        }
        let current = self.root.join("manifest.json");
        let backup = self.root.join("manifest.json.bak");
        if let Some(bytes) = read_optional(&current)? {
            match self.accept(bytes) {
                Ok(image) => {
                    self.trust(&image);
                    return Ok(Some(image));
                }
                Err(ResidencyError::UnsupportedVersion) => {
                    return Err(ResidencyError::UnsupportedVersion);
                }
                Err(_) => {}
            }
        }
        if let Some(bytes) = read_optional(&backup)? {
            match self.accept(bytes) {
                Ok(image) => {
                    self.trust(&image);
                    return Ok(Some(image));
                }
                Err(ResidencyError::UnsupportedVersion) => {}
                Err(_) => {}
            }
        }
        if current.exists() || backup.exists() {
            return Err(ResidencyError::Corrupt);
        }
        Ok(None)
    }

    /// The newest generation named by a manifest in this directory, including one
    /// whose pixels are damaged. The next write must be newer than this.
    pub fn high_water(&self) -> u64 {
        let mut high = self.committed.lock().map(|guard| *guard).unwrap_or(0);
        for name in ["manifest.json", "manifest.json.bak"] {
            if let Ok(Some(bytes)) = read_optional(&self.root.join(name)) {
                high = high.max(peek_generation(&bytes));
            }
        }
        high
    }

    pub fn save(&self, generation: u64, encoded: &EncodedStudio) -> Result<(), ResidencyError> {
        if !self.is_writer() {
            return Err(ResidencyError::Busy);
        }
        if encoded.manifest.is_empty() {
            return Err(ResidencyError::Empty);
        }
        if let Some(bytes) = read_optional(&self.root.join("manifest.json"))?
            && let Err(ResidencyError::UnsupportedVersion) = parse_manifest(&bytes)
        {
            return Err(ResidencyError::UnsupportedVersion);
        }
        let manifest = parse_manifest(&encoded.manifest)?;
        if manifest.generation != generation {
            return Err(ResidencyError::Message(
                "studio generation does not match the checkpoint".to_string(),
            ));
        }
        let needed = manifest_hashes(&manifest);
        let mut guard = self
            .committed
            .lock()
            .map_err(|_| ResidencyError::Message("studio store lock is poisoned".to_string()))?;
        let committed = (*guard).max(self.disk_generation());
        if generation < committed {
            return Err(ResidencyError::Stale { committed });
        }
        std::fs::create_dir_all(self.root.join("blobs")).map_err(io_error)?;
        let mut trusted = self
            .trusted
            .lock()
            .map_err(|_| ResidencyError::Message("studio store lock is poisoned".to_string()))?;
        for hash in &needed {
            let supplied = encoded
                .blobs
                .iter()
                .find(|(name, _)| name == hash)
                .map(|(_, bytes)| bytes.as_slice());
            ensure_blob(&self.blob_path(hash), hash, supplied, &mut trusted)?;
        }
        self.commit_manifest(&encoded.manifest)?;
        *guard = generation;
        let backup_hashes = read_optional(&self.root.join("manifest.json.bak"))?
            .and_then(|bytes| referenced_blobs(&bytes).ok())
            .unwrap_or_default();
        self.remove_unused(&needed, &backup_hashes)?;
        Ok(())
    }

    fn disk_generation(&self) -> u64 {
        read_optional(&self.root.join("manifest.json"))
            .ok()
            .flatten()
            .map(|bytes| peek_generation(&bytes))
            .unwrap_or(0)
    }

    fn trust(&self, image: &StudioImage) {
        if let Ok(mut trusted) = self.trusted.lock() {
            for (hash, _) in &image.blobs {
                note_trusted(&self.blob_path(hash), hash, &mut trusted);
            }
        }
    }

    /// A manifest plus blobs whose bytes hash to the names the manifest uses.
    fn accept(&self, manifest_bytes: Vec<u8>) -> Result<StudioImage, ResidencyError> {
        let manifest = parse_manifest(&manifest_bytes)?;
        let mut blobs = Vec::new();
        for hash in manifest_hashes(&manifest) {
            let bytes =
                std::fs::read(self.blob_path(&hash)).map_err(|_| ResidencyError::MissingBlob)?;
            blobs.push((hash, bytes));
        }
        let image = StudioImage {
            manifest: manifest_bytes,
            blobs,
        };
        restore_studio(&image)?;
        Ok(image)
    }

    fn blob_path(&self, hash: &str) -> std::path::PathBuf {
        self.root.join("blobs").join(hash)
    }

    fn commit_manifest(&self, bytes: &[u8]) -> Result<(), ResidencyError> {
        let next = self.root.join("manifest.json.next");
        let current = self.root.join("manifest.json");
        let backup = self.root.join("manifest.json.bak");
        {
            let mut file = std::fs::File::create(&next).map_err(io_error)?;
            use std::io::Write;
            file.write_all(bytes).map_err(io_error)?;
            file.sync_all().map_err(io_error)?;
        }
        if current.exists() {
            match std::fs::read(&current) {
                Ok(bytes) => match self.accept(bytes) {
                    Ok(_) => {
                        std::fs::rename(&current, &backup).map_err(io_error)?;
                    }
                    Err(ResidencyError::UnsupportedVersion) => {
                        return Err(ResidencyError::UnsupportedVersion);
                    }
                    Err(_) => {
                        std::fs::remove_file(&current).map_err(io_error)?;
                    }
                },
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(io_error(error)),
            }
        }
        std::fs::rename(&next, &current).map_err(io_error)?;
        if let Ok(dir) = std::fs::File::open(&self.root) {
            let _ = dir.sync_all();
        }
        Ok(())
    }

    fn remove_unused(
        &self,
        keep: &BTreeSet<String>,
        backup: &BTreeSet<String>,
    ) -> Result<(), ResidencyError> {
        let blobs = self.root.join("blobs");
        let entries = match std::fs::read_dir(&blobs) {
            Ok(entries) => entries,
            Err(_) => return Ok(()),
        };
        for entry in entries {
            let entry = entry.map_err(io_error)?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.ends_with(".partial") || (!keep.contains(name) && !backup.contains(name)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
        Ok(())
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[cfg(not(target_arch = "wasm32"))]
fn peek_generation(bytes: &[u8]) -> u64 {
    parse_manifest(bytes)
        .map(|manifest| manifest.generation)
        .unwrap_or(0)
}

#[cfg(not(target_arch = "wasm32"))]
fn note_trusted(
    path: &std::path::Path,
    hash: &str,
    trusted: &mut BTreeMap<String, std::time::SystemTime>,
) {
    if let Ok(modified) = std::fs::metadata(path).and_then(|meta| meta.modified()) {
        trusted.insert(hash.to_string(), modified);
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn still_trusted(
    path: &std::path::Path,
    hash: &str,
    trusted: &BTreeMap<String, std::time::SystemTime>,
) -> bool {
    let Some(seen) = trusted.get(hash) else {
        return false;
    };
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .is_ok_and(|modified| modified == *seen)
}

#[cfg(not(target_arch = "wasm32"))]
fn ensure_blob(
    path: &std::path::Path,
    hash: &str,
    supplied: Option<&[u8]>,
    trusted: &mut BTreeMap<String, std::time::SystemTime>,
) -> Result<(), ResidencyError> {
    if let Some(bytes) = supplied {
        if !blob_matches(hash, bytes) {
            return Err(ResidencyError::Corrupt);
        }
        if still_trusted(path, hash, trusted) {
            return Ok(());
        }
        if path.is_file()
            && std::fs::read(path)
                .ok()
                .is_some_and(|existing| blob_matches(hash, &existing))
        {
            note_trusted(path, hash, trusted);
            return Ok(());
        }
        write_blob(path, bytes)?;
        note_trusted(path, hash, trusted);
        return Ok(());
    }
    if still_trusted(path, hash, trusted) {
        return Ok(());
    }
    let existing = std::fs::read(path).map_err(|_| ResidencyError::MissingBlob)?;
    if !blob_matches(hash, &existing) {
        return Err(ResidencyError::Corrupt);
    }
    note_trusted(path, hash, trusted);
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn write_blob(path: &std::path::Path, bytes: &[u8]) -> Result<(), ResidencyError> {
    let partial = path.with_extension("partial");
    {
        let mut file = std::fs::File::create(&partial).map_err(io_error)?;
        use std::io::Write;
        file.write_all(bytes).map_err(io_error)?;
        file.sync_all().map_err(io_error)?;
    }
    std::fs::rename(&partial, path).map_err(io_error)?;
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
fn read_optional(path: &std::path::Path) -> Result<Option<Vec<u8>>, ResidencyError> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(io_error(error)),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn io_error(error: std::io::Error) -> ResidencyError {
    ResidencyError::Message(error.to_string())
}

#[cfg(not(target_arch = "wasm32"))]
struct DirectoryLock {
    file: std::fs::File,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for DirectoryLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn try_exclusive_lock(root: &std::path::Path) -> Result<DirectoryLock, ResidencyError> {
    std::fs::create_dir_all(root).map_err(io_error)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(root.join(".lock"))
        .map_err(io_error)?;
    match file.try_lock() {
        Ok(()) => Ok(DirectoryLock { file }),
        Err(error) => {
            let error: std::io::Error = error.into();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                Err(ResidencyError::Busy)
            } else {
                Err(io_error(error))
            }
        }
    }
}
