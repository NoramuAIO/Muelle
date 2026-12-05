use muelle_core::calendar::{
    FocusState, FocusTimer, WeekStart, days_in_month, month_grid, shift_month, weekday_of,
};

#[test]
fn calendar_grid_matches_december_2026_and_sunday_week_start() {
    // 2026-12-05 was a Saturday (weekday index 6).
    assert_eq!(weekday_of(2026, 12, 5), 6);
    assert_eq!(weekday_of(2026, 12, 1), 2);
    assert_eq!(days_in_month(2024, 2), 29);
    assert_eq!(days_in_month(2100, 2), 28);
    assert_eq!(shift_month(2026, 1, -1), (2025, 12));
    assert_eq!(shift_month(2026, 12, 1), (2027, 1));

    let grid = month_grid(2026, 12, WeekStart::Monday, Some((2026, 12, 5)));
    // Monday-first Dec 2026 starts with Nov 30 (out of month), then Dec 1..5 where Dec 5 is today.
    assert_eq!((grid[0].year, grid[0].month, grid[0].day), (2026, 11, 30));
    assert!(!grid[0].in_month);
    assert_eq!((grid[1].year, grid[1].month, grid[1].day), (2026, 12, 1));
    assert!(grid[1].in_month);
    assert_eq!(grid[5].day, 5);
    assert!(grid[5].is_today);
    assert_eq!(
        (grid[31].month, grid[31].day, grid[31].in_month),
        (12, 31, true)
    );
    assert_eq!(
        (
            grid[32].year,
            grid[32].month,
            grid[32].day,
            grid[32].in_month
        ),
        (2027, 1, 1, false)
    );

    let sunday = month_grid(2026, 12, WeekStart::Sunday, Some((2026, 12, 5)));
    assert_eq!(
        (sunday[0].month, sunday[0].day, sunday[0].in_month),
        (11, 29, false)
    );
    assert_eq!(
        (sunday[2].month, sunday[2].day, sunday[2].in_month),
        (12, 1, true)
    );
    assert_eq!(sunday[6].day, 5);
    assert!(sunday[6].is_today);
}

#[test]
fn focus_timer_adjusts_runs_pauses_resets_and_completes() {
    let mut timer = FocusTimer::new();
    assert_eq!(timer.minutes(), 30);
    assert_eq!(timer.state(), FocusState::Idle);
    assert_eq!(timer.remaining_secs(), 1800);

    timer.adjust_minutes(-30);
    assert_eq!(timer.minutes(), 5);
    timer.adjust_minutes(200);
    assert_eq!(timer.minutes(), 180);
    timer.adjust_minutes(-155);
    assert_eq!(timer.minutes(), 25);

    timer.toggle();
    assert_eq!(timer.state(), FocusState::Running);
    assert!(!timer.tick_second());
    assert_eq!(timer.remaining_secs(), 25 * 60 - 1);

    timer.toggle();
    assert_eq!(timer.state(), FocusState::Paused);
    // Tick while paused must not advance.
    assert!(!timer.tick_second());
    assert_eq!(timer.remaining_secs(), 25 * 60 - 1);

    timer.reset();
    assert_eq!(timer.state(), FocusState::Idle);
    assert_eq!(timer.remaining_secs(), 25 * 60);

    timer.adjust_minutes(-20); // 5 mins = 300 secs
    timer.toggle();
    for _ in 0..299 {
        assert!(!timer.tick_second());
    }
    assert!(timer.tick_second());
    assert_eq!(timer.state(), FocusState::Completed);
    assert_eq!(timer.remaining_secs(), 0);
}
