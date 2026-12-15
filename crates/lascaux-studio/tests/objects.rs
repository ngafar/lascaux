//! Headless object operations, and their place in a studio checkpoint.

use std::fs;
use std::path::PathBuf;
use std::time::SystemTime;

use lascaux_engine::{Command, Document};
use lascaux_studio::{
    BrushSpec, Capability, Catalog, DirectoryStore, DocumentChrome, FileAssociation, ObjectError,
    ObjectType, PropertyId, PropertyValue, Removed, Studio, StudioChrome, ToolChrome, ViewChrome,
    World, WorldRect, capture_studio, from_portable, restore_studio, to_portable,
};

fn blank(width: u32, height: u32) -> Document {
    Document::new(width, height).unwrap()
}

fn brush() -> BrushSpec {
    BrushSpec {
        size: 8.0,
        color: [10, 20, 30],
        opacity: 0.4,
    }
}

fn world() -> World {
    World::new(WorldRect::new(0.0, 0.0, 800.0, 600.0))
}

fn chrome(studio: &Studio, world: &World) -> StudioChrome {
    let documents = studio
        .documents()
        .map(|id| {
            let layer = studio
                .session(id)
                .unwrap()
                .document()
                .layer_ids()
                .next()
                .unwrap();
            DocumentChrome {
                id,
                file_name: format!("doc-{}.png", id.raw()),
                export_name: format!("doc-{}.png", id.raw()),
                project_name: None,
                association: FileAssociation::None,
                saved_revision: 1,
                active_layer: layer.raw(),
            }
        })
        .collect();
    let views = studio
        .documents()
        .filter_map(|id| world.views_of(id).next())
        .map(|view| ViewChrome {
            view: view.raw(),
            fit: true,
            zoom: 1.0,
            center_x: 0.0,
            center_y: 0.0,
        })
        .collect();
    StudioChrome {
        documents,
        views,
        tools: ToolChrome {
            tool: "brush".to_string(),
            brush_size: 4.0,
            brush_color: [0, 0, 0],
            brush_opacity: 1.0,
            selection_mode: "replace".to_string(),
        },
    }
}

fn scratch() -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "lascaux-objects-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn artwork_properties_come_from_the_session() {
    let mut studio = Studio::new();
    let document = studio.open(blank(4, 3));
    let mut objects = Catalog::new();
    let artwork = objects.insert_artwork(document, "Sketch").unwrap();
    let inspection = objects.inspect(artwork, &studio).unwrap();
    assert_eq!(inspection.kind, ObjectType::Artwork);
    assert_eq!(inspection.identity.raw(), 1);
    assert!(inspection.properties.iter().any(|property| {
        property.id == PropertyId::Width && property.value == PropertyValue::Integer(4)
    }));
    assert!(inspection.properties.iter().any(|property| {
        property.id == PropertyId::Layers && property.value == PropertyValue::Text("Layer 1".into())
    }));
    assert!(!inspection.capabilities.contains(&Capability::CloseView));
    assert!(inspection.capabilities.contains(&Capability::Show));

    studio
        .execute(
            document,
            Command::Resize {
                width: 6,
                height: 5,
            },
        )
        .unwrap();
    let again = objects.inspect(artwork, &studio).unwrap();
    assert!(again.properties.iter().any(|property| {
        property.id == PropertyId::Width && property.value == PropertyValue::Integer(6)
    }));
    assert_eq!(
        objects.set_property(artwork, PropertyId::Width, PropertyValue::Integer(1),),
        Err(ObjectError::Unsupported)
    );
}

#[test]
fn rename_rejects_an_empty_name_and_keeps_the_pixels() {
    let mut studio = Studio::new();
    let document = studio.open(blank(2, 2));
    let before = studio.session(document).unwrap().document().clone();
    let mut objects = Catalog::new();
    let artwork = objects.insert_artwork(document, "Sketch").unwrap();
    assert_eq!(objects.rename(artwork, "  "), Err(ObjectError::EmptyName));
    assert_eq!(objects.name(artwork).unwrap(), "Sketch");
    objects.rename(artwork, "Study").unwrap();
    assert_eq!(objects.name(artwork).unwrap(), "Study");
    assert_eq!(
        studio.session(document).unwrap().document().width(),
        before.width()
    );
}

#[test]
fn duplicating_artwork_opens_a_new_session_and_leaves_the_source() {
    let mut studio = Studio::new();
    let mut space = world();
    let source = studio.open(blank(3, 2));
    space.open_view(source);
    let mut objects = Catalog::new();
    let artwork = objects.insert_artwork(source, "Sketch").unwrap();
    let _ = objects.set_view(artwork, space.views_of(source).next());
    let copy = objects.duplicate_artwork(artwork, &mut studio).unwrap();
    assert_ne!(copy.document, source);
    assert!(studio.is_open(source));
    assert!(objects.artwork_for(source).is_some());
    assert_eq!(objects.view(copy.object).unwrap(), None);
    assert_eq!(objects.name(copy.object).unwrap(), "Sketch copy");
    studio
        .execute(
            copy.document,
            Command::Resize {
                width: 1,
                height: 1,
            },
        )
        .unwrap();
    assert_eq!(studio.session(source).unwrap().document().width(), 3);
    assert_eq!(studio.session(copy.document).unwrap().document().width(), 1);
    assert!(
        objects
            .capabilities(artwork)
            .unwrap()
            .contains(&Capability::CloseView)
    );
}

#[test]
fn a_brush_activates_without_changing_the_stored_object() {
    let mut objects = Catalog::new();
    let id = objects.capture_brush("Ink", brush()).unwrap();
    let stored = objects.activate(id).unwrap();
    objects
        .set_property(id, PropertyId::Size, PropertyValue::Number(12.0))
        .unwrap();
    assert_eq!(objects.activate(id).unwrap().size, 12.0);
    assert_ne!(stored.size, 12.0);
    let copy = objects.duplicate_brush(id).unwrap();
    assert_eq!(objects.activate(copy).unwrap().size, 12.0);
    assert_eq!(objects.name(copy).unwrap(), "Ink copy");
    assert_eq!(
        objects.set_property(id, PropertyId::Opacity, PropertyValue::Number(2.0)),
        Err(ObjectError::InvalidValue)
    );
    assert_eq!(objects.activate(id).unwrap().opacity, brush().opacity);
    let studio = Studio::new();
    let mut space = world();
    assert!(matches!(
        objects.delete(id, &mut studio.clone(), &mut space),
        Ok(Removed::Brush)
    ));
    assert_eq!(objects.activate(id), Err(ObjectError::Unknown));
    assert!(objects.activate(copy).is_ok());
    assert_eq!(
        objects.show(copy, &mut space),
        Err(ObjectError::Unsupported)
    );
}

#[test]
fn show_and_close_view_follow_capabilities_and_a_move_does_not_change_the_object() {
    let mut studio = Studio::new();
    let mut space = world();
    let document = studio.open(blank(2, 2));
    let mut objects = Catalog::new();
    let artwork = objects.insert_artwork(document, "Sketch").unwrap();
    let before = objects.inspect(artwork, &studio).unwrap();
    let opened = objects.show(artwork, &mut space).unwrap();
    let frame = space.frame(opened.object).unwrap();
    space
        .begin_gesture(
            opened.object,
            lascaux_studio::GestureKind::Move,
            lascaux_studio::WorldPoint {
                x: frame.x + 4.0,
                y: frame.y + 4.0,
            },
        )
        .unwrap();
    space
        .update_gesture(lascaux_studio::WorldPoint {
            x: frame.x + 40.0,
            y: frame.y + 24.0,
        })
        .unwrap();
    space.end_gesture();
    assert_ne!(space.frame(opened.object).unwrap().x, frame.x);
    let after = objects.inspect(artwork, &studio).unwrap();
    assert_eq!(after.name, before.name);
    assert_eq!(after.properties, before.properties);
    assert_eq!(objects.view(artwork).unwrap(), Some(opened.view));
    assert!(
        !objects
            .capabilities(artwork)
            .unwrap()
            .contains(&Capability::Show)
    );
    objects.close_view(artwork, &mut space).unwrap();
    assert_eq!(objects.view(artwork).unwrap(), None);
    assert_eq!(space.views_of(document).count(), 0);
    assert!(studio.is_open(document));
    let removed = objects.delete(artwork, &mut studio, &mut space).unwrap();
    assert!(matches!(removed, Removed::Artwork { .. }));
    assert!(!studio.is_open(document));
    assert!(objects.is_empty());
}

#[test]
fn two_documents_and_a_brush_survive_restart_backup_and_a_version_one_snapshot() {
    let mut studio = Studio::new();
    let mut space = world();
    let first = studio.open(blank(2, 2));
    let second = studio.open(blank(3, 1));
    space.open_view(first);
    let second_view = space.open_view(second).view;
    let mut objects = Catalog::new();
    let first_object = objects.insert_artwork(first, "One").unwrap();
    let second_object = objects.insert_artwork(second, "Two").unwrap();
    let _ = objects.set_view(first_object, space.views_of(first).next());
    let _ = objects.set_view(second_object, Some(second_view));
    objects.close_view(second_object, &mut space).unwrap();
    let brush_id = objects.capture_brush("Ink", brush()).unwrap();
    let meta = chrome(&studio, &space);
    let encoded = capture_studio(&studio, &space, &meta, &objects, &mut None, 1, 4).unwrap();

    let dir = scratch();
    let store = DirectoryStore::new(&dir);
    store.acquire().unwrap();
    store.save(4, &encoded).unwrap();
    drop(store);
    let store = DirectoryStore::new(&dir);
    store.acquire().unwrap();
    let image = store.load().unwrap().unwrap();
    let restored = restore_studio(&image).unwrap();
    assert_eq!(restored.studio.documents().count(), 2);
    assert_eq!(restored.objects.name(first_object).unwrap(), "One");
    assert!(restored.objects.view(first_object).unwrap().is_some());
    assert_eq!(restored.objects.view(second_object).unwrap(), None);
    assert_eq!(restored.world.views_of(second).count(), 0);
    assert_eq!(restored.objects.activate(brush_id).unwrap(), brush());
    assert!(
        restored
            .world
            .chrome(lascaux_studio::ObjectRole::Inspector)
            .is_some()
    );

    let portable = to_portable(&image).unwrap();
    let from_backup = restore_studio(&from_portable(&portable).unwrap()).unwrap();
    assert_eq!(
        from_backup.objects.activate(brush_id).unwrap().color,
        [10, 20, 30]
    );
    assert_eq!(from_backup.studio.documents().count(), 2);

    let mut versioned = serde_json::from_slice::<serde_json::Value>(&image.manifest).unwrap();
    versioned["format_version"] = serde_json::json!(1);
    versioned.as_object_mut().unwrap().remove("objects");
    let legacy = lascaux_studio::StudioImage {
        manifest: serde_json::to_vec(&versioned).unwrap(),
        blobs: image.blobs.clone(),
    };
    let migrated = restore_studio(&legacy).unwrap();
    assert_eq!(migrated.studio.documents().count(), 2);
    let migrated_second = migrated.objects.artwork_for(second).unwrap();
    assert_eq!(migrated.objects.view(migrated_second).unwrap(), None);
    assert_eq!(
        migrated
            .objects
            .kind(migrated.objects.artwork_for(first).unwrap())
            .unwrap(),
        ObjectType::Artwork
    );
    assert!(
        migrated
            .objects
            .ids()
            .all(|id| migrated.objects.kind(id).unwrap() == ObjectType::Artwork)
    );
    let _ = fs::remove_dir_all(&dir);
}
