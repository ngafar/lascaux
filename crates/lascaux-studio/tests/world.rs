use lascaux_engine::{Command, Document};
use lascaux_studio::{
    DocumentId, GestureKind, ObjectRole, ResizeEdge, Studio, ViewId, World, WorldError, WorldPoint,
    WorldRect,
};

fn bounds() -> WorldRect {
    WorldRect::new(0.0, 0.0, 960.0, 600.0)
}

fn blank(width: u32, height: u32) -> Document {
    Document::new(width, height).unwrap()
}

fn open_pair() -> (Studio, World, DocumentId, DocumentId) {
    let mut studio = Studio::new();
    let first = studio.open(blank(4, 4));
    let second = studio.open(blank(5, 5));
    let mut world = World::new(bounds());
    world.open_view(first);
    world.open_view(second);
    (studio, world, first, second)
}

#[test]
fn a_view_is_not_the_document_and_two_views_stay_distinct() {
    let mut studio = Studio::new();
    let document = studio.open(blank(8, 8));
    let mut world = World::new(bounds());
    let first = world.open_view(document);
    let second = world.open_view(document);

    assert_ne!(first.view, second.view);
    assert_eq!(world.document_for_view(first.view), Some(document));
    assert_eq!(world.document_for_view(second.view), Some(document));
    assert_eq!(world.views_of(document).count(), 2);
    let _: ViewId = first.view;

    world.close_view(first.view).unwrap();
    assert!(studio.is_open(document));
    assert_eq!(
        world.views_of(document).collect::<Vec<_>>(),
        vec![second.view]
    );
    assert_eq!(world.close_view(first.view), Err(WorldError::UnknownObject));

    let removed = world.close_document(document);
    assert_eq!(removed, vec![second.view]);
    assert!(studio.is_open(document));
    assert_eq!(world.views_of(document).count(), 0);
    assert_eq!(world.focused_document(), None);

    let reopened = world.open_view(document);
    assert_ne!(reopened.view, first.view);
    assert_ne!(reopened.view, second.view);
}

#[test]
fn commands_follow_the_focused_artwork_and_leave_the_other_session() {
    let (mut studio, mut world, first, second) = open_pair();
    assert_eq!(world.focused_document(), Some(second));
    let frame = world.frame(world.artwork_for(second).unwrap()).unwrap();

    studio
        .execute(
            world.focused_document().unwrap(),
            Command::Resize {
                width: 9,
                height: 3,
            },
        )
        .unwrap();
    assert_eq!(studio.session(second).unwrap().document().width(), 9);
    assert_eq!(studio.session(first).unwrap().document().width(), 4);
    assert_eq!(
        world.frame(world.artwork_for(second).unwrap()).unwrap(),
        frame
    );

    world.focus(world.artwork_for(first).unwrap()).unwrap();
    assert_eq!(world.focused_document(), Some(first));
    studio
        .execute(
            world.focused_document().unwrap(),
            Command::Resize {
                width: 2,
                height: 2,
            },
        )
        .unwrap();
    assert_eq!(studio.session(first).unwrap().document().width(), 2);
    assert_eq!(studio.session(second).unwrap().document().width(), 9);
    assert_eq!(
        world.frame(world.artwork_for(second).unwrap()).unwrap(),
        frame
    );
}

#[test]
fn resizing_a_window_does_not_resize_the_image() {
    let (studio, mut world, _, second) = open_pair();
    let object = world.artwork_for(second).unwrap();
    let frame = world.frame(object).unwrap();
    let width = studio.session(second).unwrap().document().width();
    let edge = WorldPoint {
        x: frame.right(),
        y: frame.y + 40.0,
    };
    world
        .begin_gesture(object, GestureKind::Resize(ResizeEdge::East), edge)
        .unwrap();
    world
        .update_gesture(WorldPoint {
            x: edge.x + 50.0,
            y: edge.y,
        })
        .unwrap();
    assert!(world.frame(object).unwrap().width > frame.width);
    assert_eq!(studio.session(second).unwrap().document().width(), width);
    assert!(!world.is_maximized(object));
}

#[test]
fn moving_a_window_snaps_and_does_not_change_its_size() {
    let mut studio = Studio::new();
    let document = studio.open(blank(4, 4));
    let mut world = World::new(bounds());
    let opened = world.open_view(document);
    let start = world.frame(opened.object).unwrap();
    let toolbar = world
        .frame(world.chrome(ObjectRole::Toolbar).unwrap())
        .unwrap();
    let pointer = WorldPoint { x: 20.0, y: 20.0 };
    world
        .begin_gesture(opened.object, GestureKind::Move, pointer)
        .unwrap();
    world
        .update_gesture(WorldPoint {
            x: pointer.x - 10.0,
            y: pointer.y,
        })
        .unwrap();
    let frame = world.frame(opened.object).unwrap();
    assert_eq!(frame.x, toolbar.right());
    assert_eq!(frame.y, start.y);
    assert_eq!(frame.width, start.width);
    assert_eq!(frame.height, start.height);
    assert_eq!(studio.session(document).unwrap().document().width(), 4);
}

#[test]
fn overlap_hits_the_top_window_until_focus_raises_the_other() {
    let (_studio, mut world, first, second) = open_pair();
    let back = world.artwork_for(first).unwrap();
    let front = world.artwork_for(second).unwrap();
    let frame = world.frame(front).unwrap();
    let point = WorldPoint {
        x: frame.x + frame.width / 2.0,
        y: frame.y + frame.height / 2.0,
    };
    assert!(world.frame(back).unwrap().contains(point));
    assert_eq!(world.hit(point), Some(front));
    assert_eq!(world.stack().last().copied(), Some(front));

    world.focus(back).unwrap();
    assert_eq!(world.hit(point), Some(back));
    assert_eq!(world.stack().last().copied(), Some(back));
    assert_eq!(world.focused_document(), Some(first));
}

#[test]
fn a_content_gesture_keeps_the_window_when_the_pointer_crosses_another() {
    let (_studio, mut world, first, second) = open_pair();
    let back = world.artwork_for(first).unwrap();
    let front = world.artwork_for(second).unwrap();
    let frame = world.frame(front).unwrap();
    let point = WorldPoint {
        x: frame.x + 32.0,
        y: frame.y + 32.0,
    };
    world.focus(back).unwrap();
    let owned = world.frame(back).unwrap();
    world
        .begin_gesture(back, GestureKind::Content, point)
        .unwrap();
    assert_eq!(world.pointer_target(point), Some(back));
    assert_eq!(
        world.begin_gesture(front, GestureKind::Move, point),
        Err(WorldError::GestureBusy)
    );
    world
        .update_gesture(WorldPoint {
            x: point.x + 80.0,
            y: point.y + 40.0,
        })
        .unwrap();
    assert_eq!(world.frame(back).unwrap(), owned);
    assert_eq!(world.frame(front).unwrap(), frame);
    assert_eq!(
        world.gesture().map(|gesture| gesture.kind),
        Some(GestureKind::Content)
    );

    world.end_gesture();
    assert!(world.gesture().is_none());
    assert_eq!(world.pointer_target(point), Some(back));
    assert_eq!(world.update_gesture(point), Err(WorldError::NoGesture));
}

#[test]
fn hiding_an_object_drops_it_from_hit_testing() {
    let (_studio, mut world, _, second) = open_pair();
    let front = world.artwork_for(second).unwrap();
    let frame = world.frame(front).unwrap();
    let point = WorldPoint {
        x: frame.x + 16.0,
        y: frame.y + 16.0,
    };
    assert_eq!(world.hit(point), Some(front));
    let hidden = world.views_of(second).next().unwrap();
    world.set_visible(front, false).unwrap();
    assert_ne!(world.hit(point), Some(front));
    assert_eq!(world.focus(front), Err(WorldError::NotVisible));
    assert!(!world.shown_views().contains(&hidden));
    assert_ne!(world.focused_document(), Some(second));
}

#[test]
fn shrinking_the_workspace_brings_a_parked_title_back() {
    let (_studio, mut world, _, second) = open_pair();
    let object = world.artwork_for(second).unwrap();
    let origin = WorldPoint { x: 0.0, y: 0.0 };
    world
        .begin_gesture(object, GestureKind::Move, origin)
        .unwrap();
    world
        .update_gesture(WorldPoint { x: 2500.0, y: 0.0 })
        .unwrap();
    world.end_gesture();
    let parked = world.frame(object).unwrap();
    assert!(parked.x > bounds().right());

    world.set_bounds(bounds());
    assert_eq!(world.frame(object).unwrap().x, parked.x);

    let shrunk = WorldRect::new(0.0, 0.0, 400.0, 300.0);
    world.set_bounds(shrunk);
    let recovered = world.frame(object).unwrap();
    let title = WorldRect::new(
        recovered.x,
        recovered.y,
        recovered.width.min(64.0),
        lascaux_studio::TITLE_BAR,
    );
    assert!(title.intersects(world.bounds()));
}

#[test]
fn reset_layout_shows_tools_and_restores_the_default_frames() {
    let (_studio, mut world, _, second) = open_pair();
    let toolbar = world.chrome(ObjectRole::Toolbar).unwrap();
    let artwork = world.artwork_for(second).unwrap();
    world.set_visible(toolbar, false).unwrap();
    world.maximize_artwork().unwrap();
    assert!(world.is_maximized(artwork));
    assert!(!world.is_visible(toolbar));

    world.restore_tools();
    assert!(world.is_visible(toolbar));
    assert!(world.is_maximized(artwork));

    world.reset_layout();
    assert!(world.is_visible(toolbar));
    assert!(!world.is_maximized(artwork));
    let fresh = World::new(bounds());
    for role in [
        ObjectRole::Toolbar,
        ObjectRole::ToolOptions,
        ObjectRole::Layers,
        ObjectRole::Inspector,
    ] {
        let left = world.frame(world.chrome(role).unwrap()).unwrap();
        let right = fresh.frame(fresh.chrome(role).unwrap()).unwrap();
        assert_eq!(left, right);
    }
    assert_eq!(
        world.frame(world.artwork_for(second).unwrap()).unwrap(),
        fresh_second_frame()
    );
}

fn fresh_second_frame() -> WorldRect {
    let mut world = World::new(bounds());
    let mut studio = Studio::new();
    let first = studio.open(blank(1, 1));
    let second = studio.open(blank(1, 1));
    world.open_view(first);
    let opened = world.open_view(second);
    world.frame(opened.object).unwrap()
}

#[test]
fn maximize_toggles_and_every_object_can_take_focus() {
    let (_studio, mut world, first, _) = open_pair();
    for id in world.stack() {
        assert_eq!(world.is_focus_eligible(id), Some(true));
    }
    let artwork = world.artwork_for(first).unwrap();
    world.focus(artwork).unwrap();
    let before = world.frame(artwork).unwrap();
    world.maximize_artwork().unwrap();
    assert!(world.is_maximized(artwork));
    assert_ne!(world.frame(artwork).unwrap().width, before.width);
    world.maximize_artwork().unwrap();
    assert!(!world.is_maximized(artwork));
    assert_eq!(world.frame(artwork).unwrap(), before);
    world.focus_artwork().unwrap();
    assert_eq!(world.focused_document(), Some(first));
}

#[test]
fn closing_a_document_removes_only_its_views() {
    let (mut studio, mut world, first, second) = open_pair();
    let kept = world.views_of(first).next().unwrap();
    let removed = world.close_document(second);
    assert_eq!(removed.len(), 1);
    studio.close(second).unwrap();
    assert!(studio.is_open(first));
    assert_eq!(world.views_of(first).collect::<Vec<_>>(), vec![kept]);
    assert_eq!(world.views_of(second).count(), 0);
    assert_eq!(world.focused_document(), Some(first));
    assert!(world.frame(world.artwork_for(first).unwrap()).is_some());
}

#[test]
fn tool_windows_keep_enough_room_for_their_controls() {
    let mut world = World::new(bounds());
    let options = world.chrome(ObjectRole::ToolOptions).unwrap();
    let toolbar = world.chrome(ObjectRole::Toolbar).unwrap();
    let options_frame = world.frame(options).unwrap();
    let toolbar_frame = world.frame(toolbar).unwrap();
    assert!(
        options_frame.height >= lascaux_studio::TITLE_BAR + 36.0,
        "tool options need a content row under the title, got {}",
        options_frame.height
    );
    assert!(
        toolbar_frame.height >= lascaux_studio::TITLE_BAR + 6.0 * 28.0,
        "the toolbar needs six buttons, got {}",
        toolbar_frame.height
    );

    let top = WorldPoint {
        x: options_frame.x + 20.0,
        y: options_frame.y,
    };
    world
        .begin_gesture(options, GestureKind::Resize(ResizeEdge::North), top)
        .unwrap();
    world
        .update_gesture(WorldPoint {
            x: top.x,
            y: options_frame.bottom(),
        })
        .unwrap();
    assert!(world.frame(options).unwrap().height + 0.5 >= lascaux_studio::TITLE_BAR + 36.0);
    world.end_gesture();

    let toolbar_top = WorldPoint {
        x: toolbar_frame.x + 8.0,
        y: toolbar_frame.y,
    };
    world
        .begin_gesture(toolbar, GestureKind::Resize(ResizeEdge::North), toolbar_top)
        .unwrap();
    world
        .update_gesture(WorldPoint {
            x: toolbar_top.x,
            y: toolbar_frame.bottom(),
        })
        .unwrap();
    assert!(world.frame(toolbar).unwrap().height + 0.5 >= lascaux_studio::TITLE_BAR + 6.0 * 28.0);
}
