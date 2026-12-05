//! Pure Gregorian calendar grid math and Focus countdown timer state.

/// First column of the weekly calendar grid.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum WeekStart {
    #[default]
    Monday,
    Sunday,
}

/// One cell inside a 6-row × 7-column monthly calendar grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CalendarCell {
    pub year: i32,
    pub month: u8,
    pub day: u8,
    pub in_month: bool,
    pub is_today: bool,
}

/// Current lifecycle phase of the Focus countdown timer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FocusState {
    #[default]
    Idle,
    Running,
    Paused,
    Completed,
}

/// Stateful countdown timer matching the bottom Focus bar (5–180 minutes, default 30).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FocusTimer {
    minutes: u32,
    remaining_secs: u32,
    state: FocusState,
}

impl Default for FocusTimer {
    fn default() -> Self {
        Self::new()
    }
}

impl FocusTimer {
    pub const MIN_MINUTES: u32 = 5;
    pub const MAX_MINUTES: u32 = 180;
    pub const DEFAULT_MINUTES: u32 = 30;
    pub const STEP_MINUTES: i32 = 5;

    #[must_use]
    pub const fn new() -> Self {
        Self {
            minutes: Self::DEFAULT_MINUTES,
            remaining_secs: Self::DEFAULT_MINUTES * 60,
            state: FocusState::Idle,
        }
    }

    #[must_use]
    pub const fn minutes(&self) -> u32 {
        self.minutes
    }

    #[must_use]
    pub const fn remaining_secs(&self) -> u32 {
        self.remaining_secs
    }

    #[must_use]
    pub const fn state(&self) -> FocusState {
        self.state
    }

    /// Adjusts the target duration when idle or completed.
    pub fn adjust_minutes(&mut self, delta: i32) {
        if matches!(self.state, FocusState::Running | FocusState::Paused) {
            return;
        }
        let next = (self.minutes as i32 + delta)
            .clamp(Self::MIN_MINUTES as i32, Self::MAX_MINUTES as i32) as u32;
        self.minutes = next;
        self.remaining_secs = next * 60;
        self.state = FocusState::Idle;
    }

    /// Updates the default duration from configuration when idle.
    pub fn set_default_minutes(&mut self, minutes: u32) {
        if self.state != FocusState::Idle {
            return;
        }
        let clamped = minutes.clamp(Self::MIN_MINUTES, Self::MAX_MINUTES);
        self.minutes = clamped;
        self.remaining_secs = clamped * 60;
    }

    /// Starts, pauses, or resumes the Focus timer.
    pub fn toggle(&mut self) {
        match self.state {
            FocusState::Idle | FocusState::Completed => {
                self.remaining_secs = self.minutes * 60;
                self.state = FocusState::Running;
            }
            FocusState::Running => {
                self.state = FocusState::Paused;
            }
            FocusState::Paused => {
                self.state = FocusState::Running;
            }
        }
    }

    /// Resets the timer back to its configured minute count.
    pub fn reset(&mut self) {
        self.remaining_secs = self.minutes * 60;
        self.state = FocusState::Idle;
    }

    /// Advances the timer by one second when running. Returns `true` when it finishes.
    pub fn tick_second(&mut self) -> bool {
        if self.state != FocusState::Running {
            return false;
        }
        if self.remaining_secs <= 1 {
            self.remaining_secs = 0;
            self.state = FocusState::Completed;
            true
        } else {
            self.remaining_secs -= 1;
            false
        }
    }

    /// Formats the remaining countdown as `MM:SS`.
    #[must_use]
    pub fn formatted_remaining(&self) -> String {
        let mins = self.remaining_secs / 60;
        let secs = self.remaining_secs % 60;
        format!("{mins:02}:{secs:02}")
    }
}

/// Returns `true` if `year` is a leap year in the proleptic Gregorian calendar.
#[must_use]
pub const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

/// Number of days in `(year, month)` where `month` is `1..=12`.
#[must_use]
pub const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Day of week (`0` = Sunday .. `6` = Saturday) using Hinnant's civil calendar algorithm.
#[must_use]
pub const fn weekday_of(year: i32, month: u8, day: u8) -> u8 {
    let m = month as i32;
    let y = year - if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + day as i32 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    (days + 4).rem_euclid(7) as u8
}

/// Shifts `(year, month)` by `delta` months across year boundaries.
#[must_use]
pub const fn shift_month(year: i32, month: u8, delta: i32) -> (i32, u8) {
    let clamped = if month < 1 {
        1
    } else if month > 12 {
        12
    } else {
        month
    };
    let total = year * 12 + (clamped as i32 - 1) + delta;
    let next_year = total.div_euclid(12);
    let next_month = total.rem_euclid(12) as u8 + 1;
    (next_year, next_month)
}

/// Builds a 42-cell (6 × 7) monthly grid starting on `week_start`.
#[must_use]
pub fn month_grid(
    year: i32,
    month: u8,
    week_start: WeekStart,
    today: Option<(i32, u8, u8)>,
) -> [CalendarCell; 42] {
    let month = month.clamp(1, 12);
    let first_wd = weekday_of(year, month, 1);
    let start_offset = match week_start {
        WeekStart::Monday => 1,
        WeekStart::Sunday => 0,
    };
    let leading = ((first_wd + 7 - start_offset) % 7) as usize;
    let (prev_year, prev_month) = shift_month(year, month, -1);
    let prev_days = days_in_month(prev_year, prev_month);
    let cur_days = days_in_month(year, month);
    let (next_year, next_month) = shift_month(year, month, 1);

    let make_cell = |y: i32, m: u8, d: u8, in_month: bool| CalendarCell {
        year: y,
        month: m,
        day: d,
        in_month,
        is_today: today == Some((y, m, d)),
    };

    std::array::from_fn(|index| {
        if index < leading {
            let day = prev_days - (leading - index) as u8 + 1;
            make_cell(prev_year, prev_month, day, false)
        } else {
            let offset = index - leading;
            if offset < usize::from(cur_days) {
                make_cell(year, month, offset as u8 + 1, true)
            } else {
                let day = (offset - usize::from(cur_days)) as u8 + 1;
                make_cell(next_year, next_month, day, false)
            }
        }
    })
}
