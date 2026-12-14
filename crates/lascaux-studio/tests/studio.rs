use lascaux_engine::{Command, Document, DocumentError, EngineError};
use lascaux_studio::{DocumentScope, Studio, StudioError};

fn blank(width: u32, height: u32) -> Document {
    Document::new(width, height).unwrap()
}

#[test]
fn opening_adds_a_session_and_leaves_the_others() {
    let mut studio = Studio::new();
    let first = studio.open(blank(2, 2));
    let second = studio.open(blank(3, 1));

    assert_eq!(studio.documents().collect::<Vec<_>>(), vec![first, second]);
    assert_eq!(studio.active(), Some(second));
    assert_eq!(studio.session(first).unwrap().document().width(), 2);
    assert_eq!(studio.session(second).unwrap().document().width(), 3);
    assert!(first.raw() < second.raw());
}

#[test]
fn switch_and_close_do_not_destroy_the_remaining_sessions() {
    let mut studio = Studio::new();
    let first = studio.open(blank(2, 2));
    let middle = studio.open(blank(3, 3));
    let last = studio.open(blank(4, 4));
    studio
        .execute(
            first,
            Command::Resize {
                width: 8,
                height: 2,
            },
        )
        .unwrap();

    studio.switch(first).unwrap();
    assert_eq!(studio.active(), Some(first));
    studio.close(middle).unwrap();
    assert_eq!(studio.switch(middle), Err(StudioError::UnknownDocument));
    assert_eq!(studio.close(middle), Err(StudioError::UnknownDocument));
    assert_eq!(studio.active(), Some(first));
    assert_eq!(studio.documents().collect::<Vec<_>>(), vec![first, last]);
    assert_eq!(studio.session(first).unwrap().document().width(), 8);
    assert_eq!(studio.session(last).unwrap().document().height(), 4);

    studio.switch(last).unwrap();
    studio.close(last).unwrap();
    assert_eq!(studio.active(), Some(first));
    studio.close(first).unwrap();
    assert_eq!(studio.active(), None);
    assert_eq!(studio.documents().count(), 0);
    assert_eq!(
        studio.execute(first, Command::Undo),
        Err(StudioError::UnknownDocument)
    );
}

#[test]
fn closing_the_active_document_selects_a_neighbor() {
    let mut studio = Studio::new();
    let first = studio.open(blank(1, 1));
    let second = studio.open(blank(1, 2));
    let third = studio.open(blank(1, 3));

    studio.switch(second).unwrap();
    studio.close(second).unwrap();
    assert_eq!(studio.active(), Some(first));
    assert_eq!(studio.documents().collect::<Vec<_>>(), vec![first, third]);

    studio.close(first).unwrap();
    assert_eq!(studio.active(), Some(third));

    studio.close(third).unwrap();
    assert_eq!(studio.active(), None);
}

#[test]
fn commands_and_history_stay_on_the_addressed_document() {
    let mut studio = Studio::new();
    let first = studio.open(blank(2, 2));
    let second = studio.open(blank(3, 3));
    assert_eq!(studio.active(), Some(second));

    studio
        .execute(
            first,
            Command::Resize {
                width: 5,
                height: 4,
            },
        )
        .unwrap();
    studio
        .execute(
            second,
            Command::Resize {
                width: 6,
                height: 3,
            },
        )
        .unwrap();
    studio.execute(first, Command::Undo).unwrap();

    assert_eq!(studio.session(first).unwrap().document().width(), 2);
    assert_eq!(studio.session(second).unwrap().document().width(), 6);
    assert_eq!(studio.active(), Some(second));

    studio.execute(second, Command::Undo).unwrap();
    studio.execute(first, Command::Redo).unwrap();
    assert_eq!(studio.session(first).unwrap().document().width(), 5);
    assert_eq!(studio.session(second).unwrap().document().width(), 3);

    let failed = studio.execute(
        first,
        Command::Resize {
            width: 0,
            height: 4,
        },
    );
    assert_eq!(
        failed,
        Err(StudioError::Engine(EngineError::Document(
            DocumentError::ZeroDimension
        )))
    );
    assert_eq!(studio.session(first).unwrap().document().width(), 5);
    assert_eq!(studio.session(second).unwrap().document().width(), 3);
    assert!(matches!(
        studio.session(first).unwrap().selection(),
        lascaux_engine::Selection::Inactive
    ));
    studio.execute(first, Command::SelectAll).unwrap();
    assert!(matches!(
        studio.session(first).unwrap().selection(),
        lascaux_engine::Selection::Active(_)
    ));
    assert!(matches!(
        studio.session(second).unwrap().selection(),
        lascaux_engine::Selection::Inactive
    ));
}

#[test]
fn a_finished_command_for_a_closed_document_does_not_land() {
    let mut studio = Studio::new();
    let first = studio.open(blank(2, 2));
    let second = studio.open(blank(4, 4));
    studio.close(first).unwrap();

    assert_eq!(
        studio.execute(
            first,
            Command::Resize {
                width: 9,
                height: 9
            }
        ),
        Err(StudioError::UnknownDocument)
    );
    assert!(!studio.is_open(first));
    assert_eq!(studio.session(second).unwrap().document().width(), 4);
    assert_eq!(studio.active(), Some(second));
}

#[test]
fn ids_are_not_reused_and_local_values_need_the_document() {
    let mut studio = Studio::new();
    let first = studio.open(blank(2, 2));
    let first_layer = studio
        .session(first)
        .unwrap()
        .document()
        .layer_ids()
        .next()
        .unwrap();
    let first_revision = studio.session(first).unwrap().revision();
    studio.close(first).unwrap();
    let second = studio.open(blank(2, 2));
    let second_layer = studio
        .session(second)
        .unwrap()
        .document()
        .layer_ids()
        .next()
        .unwrap();
    let second_revision = studio.session(second).unwrap().revision();

    assert_ne!(first, second);
    assert!(second.raw() > first.raw());
    assert_eq!(first_layer, second_layer);
    assert_eq!(first_revision, second_revision);
    assert_ne!(
        DocumentScope::new(first, first_layer),
        DocumentScope::new(second, second_layer)
    );
    assert_ne!(
        DocumentScope::new(first, first_revision),
        DocumentScope::new(second, second_revision)
    );
}

#[test]
fn open_documents_share_one_history_budget() {
    let mut studio = Studio::with_history_budget(300);
    let first = studio.open(blank(1, 1));
    assert_eq!(studio.session(first).unwrap().history_budget(), 300);
    studio.execute(first, Command::AddLayer).unwrap();
    assert!(studio.execute(first, Command::Undo).is_ok());

    let second = studio.open(blank(1, 1));
    assert_eq!(studio.session(first).unwrap().history_budget(), 150);
    assert_eq!(studio.session(second).unwrap().history_budget(), 150);

    studio.close(second).unwrap();
    assert_eq!(studio.session(first).unwrap().history_budget(), 300);
}

#[test]
fn a_tighter_share_drops_history_that_no_longer_fits() {
    let mut studio = Studio::with_history_budget(20_000);
    let first = studio.open(blank(64, 64));
    studio
        .execute(
            first,
            Command::Resize {
                width: 32,
                height: 32,
            },
        )
        .unwrap();
    assert!(studio.execute(first, Command::Undo).is_ok());
    assert!(studio.execute(first, Command::Redo).is_ok());

    let _second = studio.open(blank(1, 1));
    assert_eq!(
        studio.execute(first, Command::Undo),
        Err(StudioError::Engine(EngineError::EmptyHistory))
    );
}
