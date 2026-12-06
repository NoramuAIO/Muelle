//! Shared hover cursor registry and Win32 `WM_SETCURSOR` helpers.
//!
//! Each popup, panel, and bar registers its interactive hit zones whenever its
//! layout or scroll changes so `WM_SETCURSOR` resolves pointer (`IDC_HAND`) and
//! text-input (`IDC_IBEAM`) cursors synchronously without locking or re-entrancy.

use std::{collections::HashMap, sync::Mutex};

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT},
    Graphics::Gdi::ScreenToClient,
    UI::WindowsAndMessaging::{
        GetCursorPos, IDC_ARROW, IDC_HAND, IDC_IBEAM, LoadCursorW, SetCursor,
    },
};

const HTCLIENT: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum HoverCursor {
    #[default]
    Arrow,
    Hand,
    IBeam,
}

#[derive(Clone, Debug, Default)]
pub struct CursorZones {
    pub default: HoverCursor,
    pub zones: Vec<(RECT, HoverCursor)>,
}

impl CursorZones {
    #[must_use]
    pub fn resolve(&self, point: POINT) -> HoverCursor {
        for &(rect, cursor) in &self.zones {
            if contains(rect, point) {
                return cursor;
            }
        }
        self.default
    }
}

static REGISTRY: Mutex<Option<HashMap<isize, CursorZones>>> = Mutex::new(None);

fn contains(r: RECT, p: POINT) -> bool {
    p.x >= r.left && p.x < r.right && p.y >= r.top && p.y < r.bottom
}

/// Clips `r` inside `viewport`; returns `None` when completely outside.
#[must_use]
pub fn clip_to(r: RECT, viewport: RECT) -> Option<RECT> {
    let clipped = RECT {
        left: r.left.max(viewport.left),
        top: r.top.max(viewport.top),
        right: r.right.min(viewport.right),
        bottom: r.bottom.min(viewport.bottom),
    };
    (clipped.left < clipped.right && clipped.top < clipped.bottom).then_some(clipped)
}

/// Replaces interactive cursor zones for `hwnd`. Call when layout or scroll changes.
pub fn set_zones(hwnd: HWND, zones: Vec<(RECT, HoverCursor)>) {
    if hwnd.is_invalid() {
        return;
    }
    if let Ok(mut guard) = REGISTRY.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.insert(
            hwnd.0 as isize,
            CursorZones {
                default: HoverCursor::Arrow,
                zones,
            },
        );
    }
}

/// Removes `hwnd` from the cursor registry on window destruction.
pub fn clear(hwnd: HWND) {
    if hwnd.is_invalid() {
        return;
    }
    if let Ok(mut guard) = REGISTRY.lock()
        && let Some(map) = guard.as_mut()
    {
        map.remove(&(hwnd.0 as isize));
    }
}

/// Resolves the active cursor for `hwnd` at the current pointer position.
#[must_use]
pub fn resolve_for_hwnd(hwnd: HWND) -> HoverCursor {
    let mut pt = POINT::default();
    // SAFETY: Read-only pointer query and client coordinate transform.
    let ok = unsafe { GetCursorPos(&mut pt).is_ok() && ScreenToClient(hwnd, &mut pt).as_bool() };
    if !ok {
        return HoverCursor::Arrow;
    }
    if let Ok(guard) = REGISTRY.lock()
        && let Some(map) = guard.as_ref()
        && let Some(zones) = map.get(&(hwnd.0 as isize))
    {
        return zones.resolve(pt);
    }
    HoverCursor::Arrow
}

/// Handles `WM_SETCURSOR`: when inside the client area (`HTCLIENT`), sets the
/// registered hover cursor (hand/I-beam/arrow) and returns `Some(LRESULT(1))`.
pub fn handle_set_cursor(hwnd: HWND, lparam: LPARAM) -> Option<LRESULT> {
    if (lparam.0 as u32 & 0xFFFF) != HTCLIENT {
        return None;
    }
    let kind = resolve_for_hwnd(hwnd);
    apply(kind)
}

/// Refreshes the active cursor for `hwnd` immediately (e.g. during `WM_MOUSEMOVE`).
pub fn refresh(hwnd: HWND) {
    let _ = apply(resolve_for_hwnd(hwnd));
}

/// Applies an explicit [`HoverCursor`] immediately and returns `Some(LRESULT(1))`.
pub fn apply(kind: HoverCursor) -> Option<LRESULT> {
    let res = match kind {
        HoverCursor::Arrow => IDC_ARROW,
        HoverCursor::Hand => IDC_HAND,
        HoverCursor::IBeam => IDC_IBEAM,
    };
    // SAFETY: System cursor resource; `SetCursor` does not take ownership.
    if let Ok(cursor) = unsafe { LoadCursorW(None, res) } {
        unsafe { SetCursor(Some(cursor)) };
        return Some(LRESULT(1));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_specific_cursor_zones_and_falls_back_to_arrow() {
        let zones = CursorZones {
            default: HoverCursor::Arrow,
            zones: vec![
                (
                    RECT {
                        left: 10,
                        top: 10,
                        right: 60,
                        bottom: 40,
                    },
                    HoverCursor::Hand,
                ),
                (
                    RECT {
                        left: 100,
                        top: 10,
                        right: 300,
                        bottom: 44,
                    },
                    HoverCursor::IBeam,
                ),
            ],
        };
        assert_eq!(zones.resolve(POINT { x: 25, y: 20 }), HoverCursor::Hand);
        assert_eq!(zones.resolve(POINT { x: 150, y: 25 }), HoverCursor::IBeam);
        assert_eq!(zones.resolve(POINT { x: 80, y: 20 }), HoverCursor::Arrow);
    }
}
