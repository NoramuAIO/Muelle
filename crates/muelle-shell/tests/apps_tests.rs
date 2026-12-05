use muelle_shell::{
    apps::{AppCategory, AppEntry, categorize_app, current_user_name, filter_apps},
    tracker::{is_start_or_search_host, start_overlaps_dock},
};
use windows::Win32::Foundation::RECT;

#[test]
fn categorize_app_groups_productivity_developer_creativity_utilities_and_other() {
    assert_eq!(
        categorize_app(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "Google Chrome"
        ),
        AppCategory::Productivity
    );
    assert_eq!(
        categorize_app(
            r"C:\Users\u\AppData\Local\Programs\Microsoft VS Code\Code.exe",
            "Visual Studio Code"
        ),
        AppCategory::Developer
    );
    assert_eq!(
        categorize_app(
            r"shell:AppsFolder\AppleInc.AppleMusicWin_abc!App",
            "Apple Music"
        ),
        AppCategory::Creativity
    );
    assert_eq!(
        categorize_app(r"C:\Windows\System32\calc.exe", "Calculator"),
        AppCategory::Utilities
    );
    assert_eq!(
        categorize_app(r"C:\Games\Sample.exe", "Sample Game"),
        AppCategory::Other
    );
}

#[test]
fn filter_apps_prioritizes_prefix_matches_and_preserves_order() {
    let entries = vec![
        AppEntry {
            id: "a".into(),
            name: "Visual Studio Code".into(),
            category: AppCategory::Developer,
        },
        AppEntry {
            id: "b".into(),
            name: "Spotify".into(),
            category: AppCategory::Creativity,
        },
        AppEntry {
            id: "c".into(),
            name: "Code Writer".into(),
            category: AppCategory::Developer,
        },
    ];
    let filtered = filter_apps(&entries, "code");
    assert_eq!(
        filtered.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
        vec!["Code Writer", "Visual Studio Code"]
    );
    assert_eq!(filter_apps(&entries, "").len(), 3);
    assert!(!current_user_name().is_empty());
}

#[test]
fn start_host_detection_and_overlap_check_protect_bottom_and_ignore_other_monitors() {
    assert!(is_start_or_search_host(
        r"C:\Windows\SystemApps\Microsoft.Windows.StartMenuExperienceHost_cw5n1h2txyewy\StartMenuExperienceHost.exe"
    ));
    assert!(is_start_or_search_host(
        r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\SearchHost.exe"
    ));
    assert!(!is_start_or_search_host(
        r"C:\Temp\StartMenuExperienceHost.exe"
    ));

    let dock = RECT {
        left: 600,
        top: 1000,
        right: 1320,
        bottom: 1072,
    };
    let start_overlapping = Some(RECT {
        left: 560,
        top: 320,
        right: 1360,
        bottom: 1020,
    });
    let start_other_monitor = Some(RECT {
        left: -1400,
        top: 300,
        right: -600,
        bottom: 1020,
    });
    assert!(start_overlaps_dock(start_overlapping, dock));
    assert!(!start_overlaps_dock(start_other_monitor, dock));
    assert!(!start_overlaps_dock(None, dock));
}
