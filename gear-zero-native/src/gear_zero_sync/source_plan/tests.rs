use super::*;
fn file(path: &str, bytes: u64) -> Measured {
    Measured {
        path: path.into(),
        bytes,
    }
}
fn limits(bytes: u64) -> Limits {
    Limits {
        files: 20_000,
        file_bytes: 256,
        bytes,
    }
}
#[test]
fn spare_order_prefers_chat_links_then_loose_then_sheets_largest_first() {
    let files = vec![
        file("main.gd", 30),
        file("references/sheets/huge.png", 90),
        file("references/loose.png", 50),
        file("references/chat/a.png", 20),
        file("references/chat/b.png", 40),
        file("references/links/page/video.mp4", 30),
    ];
    let p = plan(&files, &Room::default(), limits(190));
    assert_eq!(
        p.held_back,
        vec![
            file("references/chat/b.png", 40),
            file("references/links/page/video.mp4", 30)
        ]
    );
    assert!(p.over.is_none());
    // Incoming traversal order cannot select a different source copy.
    let mut reversed = files.clone();
    reversed.reverse();
    assert_eq!(plan(&reversed, &Room::default(), limits(190)), p);
}
#[test]
fn required_source_notes_keyframes_screens_and_cloud_held_files_never_trim() {
    let files = vec![
        file("code.js", 280),
        file("references/notes.md", 40),
        file("references/key-frames/play.png", 40),
        file("references/screens/play.png", 40),
        file("references/chat/held.png", 40),
        file("references/chat/loose.png", 280),
    ];
    let room = Room {
        held: BTreeSet::from(["references/chat/held.png".into()]),
        ..Room::default()
    };
    let p = plan(&files, &room, limits(100));
    assert_eq!(p.held_back, vec![file("references/chat/loose.png", 280)]);
    assert_eq!(p.over.as_ref().unwrap().limit, "file");
    assert_eq!(p.over.as_ref().unwrap().largest[0].path, "code.js");
    assert_eq!(p.taken.len(), 5);
}
#[test]
fn count_limits_and_oversize_reference_files_are_handled_even_with_byte_room() {
    let files = vec![
        file("index.html", 10),
        file("references/chat/a.png", 300),
        file("references/chat/b.png", 30),
        file("references/loose.png", 10),
    ];
    let p = plan(
        &files,
        &Room::default(),
        Limits {
            files: 2,
            file_bytes: 256,
            bytes: 9999,
        },
    );
    assert_eq!(
        p.held_back,
        vec![
            file("references/chat/a.png", 300),
            file("references/chat/b.png", 30)
        ]
    );
    assert!(p.over.is_none());
}
#[test]
fn carried_source_and_added_recipe_consume_real_limits_without_double_counting() {
    let files = vec![file("main.gd", 40), file("references/chat/a.png", 40)];
    let room = Room {
        carried: vec![file("cloud.gd", 30), file("main.gd", 999)],
        recipe_bytes: Some(10),
        ..Room::default()
    };
    let p = plan(&files, &room, limits(100));
    assert_eq!(p.held_back, vec![file("references/chat/a.png", 40)]);
    assert_eq!(p.carried, vec![file("cloud.gd", 30)]);
    assert_eq!(p.recipe_bytes, Some(10));
    assert!(p.over.is_none());
    let with_recipe = vec![file(super::super::project::CONFIG, 10), file("main.gd", 40)];
    let p = plan(&with_recipe, &room, limits(100));
    assert_eq!(p.recipe_bytes, None);
    assert_eq!(p.carried.len(), 1);
}
#[test]
fn unresolvable_required_overlimits_report_largest_and_actual_totals() {
    let files = vec![
        file("a.gd", 60),
        file("b.gd", 50),
        file("references/note.json", 40),
    ];
    let p = plan(&files, &Room::default(), limits(100));
    assert!(p.held_back.is_empty());
    let over = p.over.unwrap();
    assert_eq!(over.limit, "bytes");
    assert_eq!((over.files, over.bytes, over.allowed), (3, 150, 100));
    assert_eq!(over.largest[0].path, "a.gd");
}

#[test]
fn huge_reference_metadata_cannot_hide_remaining_budget_pressure() {
    let files = vec![
        file("main.gd", 40),
        file("references/chat/a.png", 20),
        file("references/huge.png", u64::MAX),
    ];
    let p = plan(&files, &Room::default(), limits(50));
    assert_eq!(p.taken, vec![file("main.gd", 40)]);
    assert_eq!(p.held_back.len(), 2);
    assert!(p.over.is_none());
}
