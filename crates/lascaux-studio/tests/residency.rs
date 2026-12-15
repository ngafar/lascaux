//! Studio residency: history, dedup, crash safety, and portable backup.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use lascaux_engine::{Command, Document, LayerId, Selection, StrokeTool};
use lascaux_studio::{
    CaptureCache, Catalog, DirectoryStore, DocumentChrome, FileAssociation, ResidencyError, Studio,
    StudioChrome, ToolChrome, ViewChrome, World, WorldRect, capture_studio, from_portable,
    restore_studio, to_portable,
};

fn open_store(dir: &std::path::Path) -> DirectoryStore {
    let store = DirectoryStore::new(dir);
    store.acquire().unwrap();
    store
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lascaux-studio-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn tools() -> ToolChrome {
    ToolChrome {
        tool: "brush".to_string(),
        brush_size: 6.0,
        brush_color: [12, 34, 56],
        brush_opacity: 0.5,
        selection_mode: "add".to_string(),
    }
}

fn chrome(studio: &Studio, world: &World) -> StudioChrome {
    let documents = studio
        .documents()
        .map(|id| {
            let session = studio.session(id).unwrap();
            let layer = session.document().layer_ids().next().unwrap();
            DocumentChrome {
                id,
                file_name: format!("doc-{}.png", id.raw()),
                export_name: format!("doc-{}.png", id.raw()),
                project_name: None,
                association: FileAssociation::None,
                saved_revision: session.revision().raw(),
                active_layer: layer.raw(),
            }
        })
        .collect();
    let views = studio
        .documents()
        .flat_map(|id| world.views_of(id))
        .map(|view| ViewChrome {
            view: view.raw(),
            fit: false,
            zoom: 2.0,
            center_x: 1.0,
            center_y: 1.0,
        })
        .collect();
    StudioChrome {
        documents,
        views,
        tools: tools(),
    }
}

fn world() -> World {
    World::new(WorldRect::new(0.0, 0.0, 800.0, 600.0))
}

fn open_objects(_studio: &Studio, world: &World, chrome: &StudioChrome) -> Catalog {
    let mut objects = Catalog::new();
    for document in &chrome.documents {
        let id = objects
            .insert_artwork(document.id, document.file_name.clone())
            .unwrap();
        if let Some(view) = world.views_of(document.id).next() {
            objects.set_view(id, Some(view)).unwrap();
        }
    }
    objects
}

fn capture_open(
    studio: &Studio,
    world: &World,
    chrome: &StudioChrome,
    cache: &mut Option<CaptureCache>,
    stamp: u64,
    generation: u64,
) -> Result<lascaux_studio::EncodedStudio, ResidencyError> {
    let objects = open_objects(studio, world, chrome);
    capture_studio(studio, world, chrome, &objects, cache, stamp, generation)
}

fn roundtrip(
    studio: &Studio,
    world: &World,
    chrome: &StudioChrome,
) -> lascaux_studio::RestoredStudio {
    let mut cache = None;
    let encoded = capture_open(studio, world, chrome, &mut cache, 1, 1).unwrap();
    let image = lascaux_studio::StudioImage {
        manifest: encoded.manifest,
        blobs: encoded.blobs,
    };
    restore_studio(&image).unwrap()
}

fn paint(layer: LayerId) -> Command {
    Command::PaintStroke {
        id: layer,
        tool: StrokeTool::Brush,
        color: Some([9, 8, 7]),
        size: 4.0,
        opacity: 1.0,
        points: vec![[0.5, 0.5], [1.5, 0.5]],
    }
}

#[test]
fn an_empty_studio_roundtrips_without_a_document() {
    let studio = Studio::new();
    let world = world();
    let chrome = StudioChrome {
        documents: Vec::new(),
        views: Vec::new(),
        tools: tools(),
    };
    let mut restored = roundtrip(&studio, &world, &chrome);
    assert_eq!(restored.studio.documents().count(), 0);
    assert!(restored.studio.active().is_none());
    let minted = restored.studio.open(Document::new(1, 1).unwrap());
    assert_eq!(minted.raw(), 1);
    assert!(
        restored
            .world
            .chrome(lascaux_studio::ObjectRole::Toolbar)
            .is_some()
    );
    assert!(restored.world.gesture().is_none());
    assert_eq!(restored.chrome.tools.tool, "brush");
    assert_eq!(restored.chrome.tools.selection_mode, "add");
}

#[test]
fn histories_cameras_and_shared_pixels_roundtrip() {
    let mut studio = Studio::new();
    let mut world = world();
    let first_doc = Document::new(4, 4).unwrap();
    let first_layer = first_doc.layer_ids().next().unwrap();
    let duplicated = {
        let mut document = first_doc.clone();
        document.duplicate_layer(first_layer).unwrap();
        document
    };
    let first = studio.open(duplicated);
    world.open_view(first);
    let second = studio.open(Document::new(3, 2).unwrap());
    world.open_view(second);
    let second_layer = studio
        .session(second)
        .unwrap()
        .document()
        .layer_ids()
        .next()
        .unwrap();
    studio.execute(first, paint(first_layer)).unwrap();
    studio.execute(first, Command::Undo).unwrap();
    studio.execute(second, paint(second_layer)).unwrap();
    studio.execute(second, Command::SelectAll).unwrap();

    let mut meta = chrome(&studio, &world);
    meta.documents[0].association = FileAssociation::Path("/paintings/one.lascaux".to_string());
    meta.documents[0].project_name = Some("one.lascaux".to_string());
    meta.documents[0].saved_revision = 0;
    meta.documents[1].file_name = "untitled.png".to_string();
    meta.documents[1].association = FileAssociation::Browser;

    let mut cache = None;
    let encoded = capture_open(&studio, &world, &meta, &mut cache, 3, 1).unwrap();
    let layer_entries = encoded.blobs.len();
    assert!(
        layer_entries < 6,
        "shared allocations were copied {layer_entries} times"
    );
    let image = lascaux_studio::StudioImage {
        manifest: encoded.manifest.clone(),
        blobs: encoded.blobs.clone(),
    };
    let mut restored = restore_studio(&image).unwrap();
    assert_eq!(restored.studio.documents().count(), 2);
    assert_eq!(restored.studio.active().unwrap(), second);
    let kept = restored.studio.session(first).unwrap();
    assert_eq!(kept.document().layer_ids().count(), 2);
    let shares: Vec<_> = kept
        .document()
        .layer_shares()
        .map(|layer| layer.buffer)
        .collect();
    assert_eq!(
        shares[0], shares[1],
        "a duplicated layer keeps one allocation"
    );
    let before_redo = kept.revision();
    restored.studio.execute(first, Command::Redo).unwrap();
    assert_ne!(
        restored.studio.session(first).unwrap().revision(),
        before_redo
    );
    assert!(matches!(
        restored.studio.session(second).unwrap().selection(),
        Selection::Active(_)
    ));
    restored.studio.execute(second, Command::Undo).unwrap();
    assert!(matches!(
        restored.studio.session(second).unwrap().selection(),
        Selection::Inactive
    ));
    assert_eq!(
        restored.chrome.documents[0].association,
        FileAssociation::Path("/paintings/one.lascaux".to_string())
    );
    assert_eq!(
        restored.chrome.documents[1].association,
        FileAssociation::Browser
    );
    assert_eq!(restored.chrome.documents[1].file_name, "untitled.png");
    assert_eq!(restored.chrome.views[0].zoom, 2.0);
    assert!(!restored.chrome.views[0].fit);
    assert!(restored.world.gesture().is_none());
    assert_eq!(restored.world.focused_document(), Some(second));

    let portable = to_portable(&image).unwrap();
    let decoded = from_portable(&portable).unwrap();
    let again = restore_studio(&decoded).unwrap();
    assert_eq!(again.studio.active(), Some(second));
    assert_eq!(again.chrome.documents[0].saved_revision, 0);
}

#[test]
fn a_zero_budget_does_not_persist_trimmed_history() {
    let mut studio = Studio::with_history_budget(0);
    let document = Document::new(2, 2).unwrap();
    let layer = document.layer_ids().next().unwrap();
    let id = studio.open(document);
    studio.execute(id, paint(layer)).unwrap();
    let world = world();
    let mut restored = roundtrip(&studio, &world, &chrome(&studio, &world));
    assert_eq!(
        restored
            .studio
            .execute(id, Command::Undo)
            .unwrap_err()
            .to_string(),
        "history is empty"
    );
}

#[test]
fn layout_writes_do_not_rewrite_pixels() {
    let dir = scratch();
    let store = open_store(&dir);
    let mut studio = Studio::new();
    let mut world = world();
    let document = Document::new(2, 2).unwrap();
    let id = studio.open(document);
    world.open_view(id);
    let meta = chrome(&studio, &world);
    let mut cache = None;
    let encoded = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    store.save(1, &encoded).unwrap();
    cache.as_mut().unwrap().mark_sent();
    let blob = fs::read_dir(dir.join("blobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let modified = fs::metadata(&blob).unwrap().modified().unwrap();
    let before = fs::read(&blob).unwrap();
    world.maximize_artwork().unwrap();
    let moved = capture_open(&studio, &world, &meta, &mut cache, 1, 2).unwrap();
    assert!(moved.blobs.is_empty());
    store.save(2, &moved).unwrap();
    assert_eq!(fs::read(&blob).unwrap(), before);
    assert_eq!(fs::metadata(&blob).unwrap().modified().unwrap(), modified);
    let loaded = store.load().unwrap().unwrap();
    let restored = restore_studio(&loaded).unwrap();
    let frame = restored
        .world
        .frame(restored.world.artwork_for(id).unwrap())
        .unwrap();
    assert!(frame.width > 100.0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_crash_corrupt_file_or_new_version_does_not_replace_a_good_studio() {
    let dir = scratch();
    let store = open_store(&dir);
    let mut studio = Studio::new();
    let mut world = world();
    let document = Document::new(2, 1).unwrap();
    let id = studio.open(document);
    world.open_view(id);
    let meta = chrome(&studio, &world);
    let mut cache: Option<CaptureCache> = None;
    let first = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    store.save(1, &first).unwrap();
    let saved = fs::read(dir.join("manifest.json")).unwrap();
    let second = capture_open(&studio, &world, &meta, &mut cache, 1, 2).unwrap();

    fs::write(dir.join("manifest.json.next"), b"partial").unwrap();
    let loaded = store.load().unwrap().unwrap();
    assert_eq!(loaded.manifest, saved);

    store.save(2, &second).unwrap();
    fs::write(dir.join("manifest.json"), b"not json").unwrap();
    let recovered = store.load().unwrap().unwrap();
    assert_eq!(recovered.manifest, saved);

    let empty = lascaux_studio::EncodedStudio {
        manifest: Vec::new(),
        blobs: Vec::new(),
    };
    assert_eq!(store.save(3, &empty).unwrap_err(), ResidencyError::Empty);
    assert_eq!(fs::read(dir.join("manifest.json.bak")).unwrap(), saved);

    fs::write(dir.join("manifest.json.bak"), b"also bad").unwrap();
    assert_eq!(store.load().unwrap_err(), ResidencyError::Corrupt);
    assert_eq!(store.save(4, &empty).unwrap_err(), ResidencyError::Empty);
    assert_eq!(fs::read(dir.join("manifest.json")).unwrap(), b"not json");
    assert_eq!(
        fs::read(dir.join("manifest.json.bak")).unwrap(),
        b"also bad"
    );

    fs::write(dir.join("manifest.json"), &saved).unwrap();
    fs::write(dir.join("manifest.json.bak"), &saved).unwrap();
    let mut versioned = serde_json::from_slice::<serde_json::Value>(&saved).unwrap();
    versioned["format_version"] = serde_json::json!(3);
    let future = serde_json::to_vec(&versioned).unwrap();
    fs::write(dir.join("manifest.json"), &future).unwrap();
    assert_eq!(
        store.load().unwrap_err(),
        ResidencyError::UnsupportedVersion
    );
    assert_eq!(
        store.save(5, &first).unwrap_err(),
        ResidencyError::UnsupportedVersion
    );
    assert_eq!(fs::read(dir.join("manifest.json")).unwrap(), future);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_portable_backup_does_not_destroy_the_stored_studio() {
    let dir = scratch();
    let store = open_store(&dir);
    let mut studio = Studio::new();
    let mut world = world();
    let id = studio.open(Document::new(2, 2).unwrap());
    world.open_view(id);
    let meta = chrome(&studio, &world);
    let mut cache = None;
    let encoded = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    store.save(1, &encoded).unwrap();
    let image = store.load().unwrap().unwrap();
    let portable = to_portable(&image).unwrap();
    assert!(from_portable(b"not a studio").is_err());
    let broken = {
        let mut bytes = portable.clone();
        bytes.push(1);
        bytes
    };
    assert!(from_portable(&broken).is_err());
    assert_eq!(store.load().unwrap().unwrap().manifest, image.manifest);

    let decoded = from_portable(&portable).unwrap();
    let mut other = Studio::new();
    let other_id = other.open(Document::new(1, 1).unwrap());
    let mut other_world = World::new(WorldRect::new(0.0, 0.0, 800.0, 600.0));
    other_world.open_view(other_id);
    let replacement = capture_open(
        &other,
        &other_world,
        &chrome(&other, &other_world),
        &mut None,
        1,
        2,
    )
    .unwrap();
    assert_eq!(store.load().unwrap().unwrap().manifest, decoded.manifest);
    store.save(2, &replacement).unwrap();
    let previous = fs::read(dir.join("manifest.json.bak")).unwrap();
    assert_eq!(previous, decoded.manifest);
    assert_ne!(fs::read(dir.join("manifest.json")).unwrap(), previous);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_external_path_is_kept_on_the_document() {
    let mut studio = Studio::new();
    let world = world();
    let id = studio.open(Document::new(1, 1).unwrap());
    let mut meta = chrome(&studio, &world);
    meta.documents[0].association = FileAssociation::Path("/gone/painting.lascaux".to_string());
    meta.documents[0].file_name = "painting.lascaux".to_string();
    let restored = roundtrip(&studio, &world, &meta);
    assert_eq!(
        restored.chrome.documents[0].association,
        FileAssociation::Path("/gone/painting.lascaux".to_string())
    );
    assert_eq!(restored.studio.documents().next(), Some(id));
}

#[test]
fn names_and_the_active_layer_are_stored_without_repacking_pixels() {
    let mut studio = Studio::new();
    let world = world();
    let id = studio.open(Document::new(2, 2).unwrap());
    studio.execute(id, Command::AddLayer).unwrap();
    let layers: Vec<_> = studio.session(id).unwrap().document().layer_ids().collect();
    let mut meta = chrome(&studio, &world);
    meta.documents[0].active_layer = layers[0].raw();
    meta.documents[0].file_name = "untitled.png".to_string();
    meta.documents[0].saved_revision = 0;
    let mut cache = None;
    let encoded = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    cache.as_mut().unwrap().mark_sent();
    meta.documents[0].file_name = "Landscape.lascaux".to_string();
    meta.documents[0].project_name = Some("Landscape.lascaux".to_string());
    meta.documents[0].association =
        FileAssociation::Path("/paintings/Landscape.lascaux".to_string());
    meta.documents[0].saved_revision = studio.session(id).unwrap().revision().raw();
    meta.documents[0].active_layer = layers[1].raw();
    let renamed = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    assert!(renamed.blobs.is_empty());
    let restored = restore_studio(&lascaux_studio::StudioImage {
        manifest: renamed.manifest,
        blobs: encoded.blobs,
    })
    .unwrap();
    let document = &restored.chrome.documents[0];
    assert_eq!(document.file_name, "Landscape.lascaux");
    assert_eq!(document.project_name.as_deref(), Some("Landscape.lascaux"));
    assert_eq!(
        document.association,
        FileAssociation::Path("/paintings/Landscape.lascaux".to_string())
    );
    assert_eq!(document.saved_revision, meta.documents[0].saved_revision);
    assert_eq!(document.active_layer, layers[1].raw());
}

#[test]
fn an_incomplete_checkpoint_falls_back_to_the_previous_one() {
    let dir = scratch();
    let store = open_store(&dir);
    let mut studio = Studio::new();
    let mut world = world();
    let document = Document::new(2, 2).unwrap();
    let layer = document.layer_ids().next().unwrap();
    let id = studio.open(document);
    world.open_view(id);
    let meta = chrome(&studio, &world);
    let mut cache = None;
    let first = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    store.save(1, &first).unwrap();
    let before = studio.session(id).unwrap().revision();
    studio.execute(id, paint(layer)).unwrap();
    let second = capture_open(&studio, &world, &chrome(&studio, &world), &mut cache, 2, 2).unwrap();
    store.save(2, &second).unwrap();
    let first_hashes: std::collections::BTreeSet<_> =
        first.blobs.iter().map(|(hash, _)| hash.clone()).collect();
    let unique = second
        .blobs
        .iter()
        .find(|(hash, _)| !first_hashes.contains(hash))
        .expect("the stroke stored a new buffer");
    let blob = dir.join("blobs").join(&unique.0);
    fs::remove_file(&blob).unwrap();
    let recovered = store.load().unwrap().unwrap();
    assert_eq!(recovered.manifest, first.manifest);

    fs::write(&blob, vec![1; unique.1.len()]).unwrap();
    let recovered = store.load().unwrap().unwrap();
    let restored = restore_studio(&recovered).unwrap();
    assert_eq!(restored.studio.session(id).unwrap().revision(), before);
    assert_eq!(
        store.save(1, &first).unwrap_err(),
        ResidencyError::Stale { committed: 2 }
    );
    assert_ne!(fs::read(dir.join("manifest.json")).unwrap(), first.manifest);
    let kept = store.load().unwrap().unwrap();
    assert_eq!(kept.manifest, first.manifest);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_restarted_store_keeps_the_generation_and_a_second_writer_is_refused() {
    let dir = scratch();
    let generation = {
        let store = open_store(&dir);
        let mut studio = Studio::new();
        let mut world = world();
        let id = studio.open(Document::new(2, 2).unwrap());
        world.open_view(id);
        let encoded =
            capture_open(&studio, &world, &chrome(&studio, &world), &mut None, 1, 4).unwrap();
        store.save(4, &encoded).unwrap();
        let other = DirectoryStore::new(&dir);
        assert_eq!(other.acquire().unwrap_err(), ResidencyError::Busy);
        assert_eq!(other.save(5, &encoded).unwrap_err(), ResidencyError::Busy);
        store.high_water()
    };
    assert_eq!(generation, 4);
    let again = open_store(&dir);
    assert_eq!(again.high_water(), 4);
    let mut studio = Studio::new();
    let mut world = world();
    let id = studio.open(Document::new(2, 2).unwrap());
    world.open_view(id);
    let older = capture_open(&studio, &world, &chrome(&studio, &world), &mut None, 1, 1).unwrap();
    assert_eq!(
        again.save(1, &older).unwrap_err(),
        ResidencyError::Stale { committed: 4 }
    );
    let kept = again.load().unwrap().unwrap();
    assert_eq!(
        lascaux_studio::checkpoint_generation(&kept.manifest).unwrap(),
        4
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_changed_blob_is_not_committed_again() {
    let dir = scratch();
    let store = open_store(&dir);
    let mut studio = Studio::new();
    let mut world = world();
    let id = studio.open(Document::new(2, 2).unwrap());
    world.open_view(id);
    let meta = chrome(&studio, &world);
    let mut cache = None;
    let first = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    store.save(1, &first).unwrap();
    let saved = fs::read(dir.join("manifest.json")).unwrap();
    cache.as_mut().unwrap().mark_sent();
    let hash = &first.blobs[0].0;
    let blob = dir.join("blobs").join(hash);
    fs::write(&blob, vec![9; first.blobs[0].1.len()]).unwrap();
    fs::File::open(&blob)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    world.maximize_artwork().unwrap();
    let moved = capture_open(&studio, &world, &meta, &mut cache, 1, 2).unwrap();
    assert!(moved.blobs.is_empty());
    assert_eq!(store.save(2, &moved).unwrap_err(), ResidencyError::Corrupt);
    assert_eq!(fs::read(dir.join("manifest.json")).unwrap(), saved);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
#[ignore = "release-only persistence baseline"]
fn persistence_baseline() {
    use std::time::Instant;
    let mut studio = Studio::new();
    let mut world = world();
    let first = Document::new(4096, 4096).unwrap();
    let first_layer = first.layer_ids().next().unwrap();
    let first_id = studio.open(first);
    world.open_view(first_id);
    let second = Document::new(4096, 4096).unwrap();
    let second_id = studio.open(second);
    world.open_view(second_id);
    studio
        .execute(
            first_id,
            Command::PaintStroke {
                id: first_layer,
                tool: StrokeTool::Brush,
                color: Some([20, 30, 40]),
                size: 8.0,
                opacity: 1.0,
                points: vec![[10.0, 10.0], [200.0, 200.0]],
            },
        )
        .unwrap();
    let meta = chrome(&studio, &world);
    let started = Instant::now();
    let mut cache = None;
    let encoded = capture_open(&studio, &world, &meta, &mut cache, 1, 1).unwrap();
    let pack = started.elapsed();
    cache.as_mut().unwrap().mark_sent();
    let mut renamed = meta.clone();
    renamed.documents[0].file_name = "Landscape.lascaux".to_string();
    let started = Instant::now();
    let moved = capture_open(&studio, &world, &renamed, &mut cache, 1, 2).unwrap();
    let metadata = started.elapsed();
    assert!(moved.blobs.is_empty());
    let image = lascaux_studio::StudioImage {
        manifest: encoded.manifest,
        blobs: encoded.blobs,
    };
    let started = Instant::now();
    let restored = restore_studio(&image).unwrap();
    let restore = started.elapsed();
    assert_eq!(restored.studio.documents().count(), 2);
    let _ = (first_id, second_id);
    eprintln!(
        "baseline 4096 pack {pack:?} metadata {metadata:?} restore {restore:?} blobs {}",
        image.blobs.len()
    );
}
