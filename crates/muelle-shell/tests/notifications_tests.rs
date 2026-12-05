use muelle_shell::notifications::{
    NotificationItem, NotificationState, app_label_from_primary_id, filetime_to_unix_secs,
    filter_visible, parse_toast_payload, read_from_db_path,
};

#[test]
fn toast_xml_parser_extracts_title_body_entities_and_skips_badges() {
    let xml = br#"<toast>
 <visual>
  <binding template="ToastGeneric">
   <text>Antigravity &amp; Docs</text>
   <text>Build &lt;muelle&gt; &quot;succeeded&quot; &#39;now&#x27;</text>
   <text>All checks passed</text>
  </binding>
 </visual>
</toast>"#;
    let Some(parsed) = parse_toast_payload(xml) else {
        panic!("expected valid toast payload");
    };
    assert_eq!(parsed.title, "Antigravity & Docs");
    assert_eq!(
        parsed.body,
        "Build <muelle> \"succeeded\" 'now'\nAll checks passed"
    );

    assert!(parse_toast_payload(br#"<badge value="39866"/>"#).is_none());
    assert!(
        parse_toast_payload(br#"<tile><visual><binding><text>X</text></binding></visual></tile>"#)
            .is_none()
    );
    assert!(parse_toast_payload(b"").is_none());
}

#[test]
fn notification_state_filters_dismissed_and_cleared_without_hiding_newer_items() {
    let dir = std::env::temp_dir().join(format!("muelle-notif-state-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    let state_path = dir.join("notifications-state.json");

    let mut state = NotificationState {
        dnd: true,
        ..Default::default()
    };
    state.dismiss(10);
    state.clear_all(200);
    assert!(state.save(&state_path).is_ok());

    let loaded = NotificationState::load(&state_path);
    assert!(loaded.dnd);

    let items = vec![
        NotificationItem {
            id: 10,
            app_id: "a".into(),
            app_name: "Old Dismissed".into(),
            title: "One".into(),
            body: String::new(),
            arrival_unix: 250,
        },
        NotificationItem {
            id: 20,
            app_id: "a".into(),
            app_name: "Cleared".into(),
            title: "Two".into(),
            body: String::new(),
            arrival_unix: 199,
        },
        NotificationItem {
            id: 21,
            app_id: "b".into(),
            app_name: "Newer".into(),
            title: "Three".into(),
            body: "Fresh toast".into(),
            arrival_unix: 201,
        },
    ];
    let visible = filter_visible(&items, &loaded);
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].id, 21);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn app_label_and_filetime_and_missing_db_behave_safely() {
    assert_eq!(
        app_label_from_primary_id("electron.app.Antigravity"),
        "Antigravity"
    );
    assert_eq!(
        app_label_from_primary_id("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"),
        "Spotify"
    );
    let Some(secs) = filetime_to_unix_secs(134_409_326_465_900_445) else {
        panic!("expected unix seconds");
    };
    assert!(secs > 1_700_000_000);
    assert!(filetime_to_unix_secs(0).is_none());

    let missing = std::env::temp_dir().join("muelle-nonexistent-wpndatabase.db");
    let rows = read_from_db_path(&missing);
    assert!(rows.is_empty());
}
