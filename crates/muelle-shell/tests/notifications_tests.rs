use muelle_shell::notifications::{
    NotificationItem, NotificationState, app_label_from_primary_id, filetime_to_unix_secs,
    filter_visible, parse_toast_payload, read_from_db_path, resolve_ms_resource,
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
            image_path: None,
        },
        NotificationItem {
            id: 20,
            app_id: "a".into(),
            app_name: "Cleared".into(),
            title: "Two".into(),
            body: String::new(),
            arrival_unix: 199,
            image_path: None,
        },
        NotificationItem {
            id: 21,
            app_id: "b".into(),
            app_name: "Newer".into(),
            title: "Three".into(),
            body: "Fresh toast".into(),
            arrival_unix: 201,
            image_path: None,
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

#[test]
fn parses_cdata_and_local_logo_images_cleanly() {
    let dir = std::env::temp_dir().join(format!("muelle-toast-parse-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    assert!(std::fs::create_dir_all(&dir).is_ok());
    let img_path = dir.join("avatar icon.png");
    assert!(std::fs::write(&img_path, b"png").is_ok());

    let uri = format!(
        "file:///{}",
        img_path
            .to_string_lossy()
            .replace('\\', "/")
            .replace(' ', "%20")
    );
    let xml = format!(
        "<toast><visual><binding template=\"ToastGeneric\">\
         <image placement=\"hero\" src=\"https://example.com/ignored.png\"/>\
         <image id=\"1\" placement=\"appLogoOverride\" src=\"{uri}\"/>\
         <text><![CDATA[OneDrive & Sync]]></text>\
         <text>Uploaded &lt;report&gt;</text>\
         </binding></visual></toast>"
    );
    let parsed = muelle_shell::notifications::parse_toast_payload(xml.as_bytes());
    let Some(parsed) = parsed else {
        panic!("expected toast XML to parse");
    };
    assert_eq!(parsed.title, "OneDrive & Sync");
    assert_eq!(parsed.body, "Uploaded <report>");
    assert_eq!(
        parsed.image_path.as_deref(),
        Some(img_path.to_string_lossy().as_ref())
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resolves_and_humanizes_ms_resource_uris_without_touching_plain_text() {
    assert_eq!(resolve_ms_resource("Normal title", None), "Normal title");
    assert_eq!(
        resolve_ms_resource("Zamanlayıcı (2)", None),
        "Zamanlayıcı (2)"
    );
    assert_eq!(
        resolve_ms_resource("Süreölçerler yalnızca uyanıkken", None),
        "Süreölçerler yalnızca uyanıkken"
    );
    assert_eq!(resolve_ms_resource("🖼 👑👑👑👑", None), "🖼 👑👑👑👑");
    assert_eq!(
        resolve_ms_resource("ms-resource:TimerDoneText", None),
        "Timer Done Text"
    );
    assert_eq!(
        resolve_ms_resource("ms-resource:///Resources/Alarm_Snooze", None),
        "Alarm Snooze"
    );
}
