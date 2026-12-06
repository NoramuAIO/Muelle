//! Hover-only window picker. DWM owns the live previews; the dock draws cards
//! and titles without capturing or retaining the contents of other windows.

mod peek;

use std::time::{Duration, Instant};

use anyhow::Result;
use muelle_core::frame::DockEdge;
use muelle_shell::{
    system::{accent_color, animations_enabled},
    tracker,
};
use windows::{
    UI::{
        Color,
        Composition::{
            CompositionSurfaceBrush, ContainerVisual, Desktop::DesktopWindowTarget, SpriteVisual,
        },
    },
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Dwm::{DWMWA_USE_HOSTBACKDROPBRUSH, DwmSetWindowAttribute},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{GetAsyncKeyState, VK_ESCAPE},
            WindowsAndMessaging::{
                CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, HWND_TOPMOST,
                IDC_ARROW, KillTimer, LoadCursorW, MA_NOACTIVATE, RegisterClassW, SWP_NOACTIVATE,
                SWP_SHOWWINDOW, SetTimer, SetWindowPos, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONUP,
                WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONUP, WM_SETCURSOR,
                WM_TIMER, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW,
                WS_EX_TOPMOST, WS_POPUP,
            },
        },
    },
    core::{BOOL, Interface, w},
};
use windows_numerics::{Vector2, Vector3};

use crate::{
    app,
    gfx::{Gfx, Ink},
    media,
    scene::Theme,
    strings::text,
    thumbnails::Thumbnails,
};

const TIMER: usize = 1;
const PADDING: f32 = 6.0;
const GAP: f32 = 6.0;
const CARD_WIDTH: f32 = 216.0;
const CARD_HEIGHT: f32 = 152.0;
const HEADER: f32 = 24.0;
const CAPTION_HEIGHT: f32 = 30.0;
const CAPTION_INSET: f32 = 8.0;
const PREVIEW_INSET: f32 = 4.0;
const CLOSE_BUTTON_GAP: f32 = 4.0;
const MEDIA_GAP: f32 = 6.0;
const MEDIA_HEIGHT: f32 = 48.0;
const MEDIA_MIN_WIDTH: f32 = 200.0;
const MEDIA_MAX_WIDTH: f32 = 360.0;
const MEDIA_SOLO_WIDTH: f32 = 228.0;
const MEDIA_BTN_SIZE: f32 = 24.0;
const MEDIA_BTN_GAP: f32 = 2.0;

#[derive(Clone, Copy, Debug)]
pub struct MediaCardStyle {
    pub width_px: f32,
    pub height_px: f32,
    pub radius_px: f32,
}

impl Default for MediaCardStyle {
    fn default() -> Self {
        Self {
            width_px: MEDIA_SOLO_WIDTH,
            height_px: MEDIA_HEIGHT,
            radius_px: 15.0,
        }
    }
}
const OPEN_SECONDS: f32 = 0.2;
const LEAVE_DELAY: Duration = Duration::from_millis(120);

/// Pure layout shared by rendering and hit testing, including negative-origin
/// monitors. Overflow is paged instead of shrinking previews to unreadable sizes.
struct MultiWindowLayout {
    screen: RECT,
    bounds: RECT,
    cards_rect: Option<RECT>,
    media_rect: Option<RECT>,
    media_buttons: [RECT; 3],
    cards: Vec<RECT>,
    per_page: usize,
    /// The screen edge the dock is on: the view opens away from it.
    edge: DockEdge,
}

impl MultiWindowLayout {
    #[cfg(test)]
    fn new(screen: RECT, anchor: RECT, edge: DockEdge, scale: f32, count: usize) -> Self {
        Self::with_media(screen, anchor, edge, scale, count, false)
    }

    fn with_media(
        screen: RECT,
        anchor: RECT,
        edge: DockEdge,
        scale: f32,
        count: usize,
        show_media: bool,
    ) -> Self {
        Self::with_media_style(
            screen,
            anchor,
            edge,
            scale,
            count,
            show_media,
            MediaCardStyle::default(),
        )
    }

    fn with_media_style(
        screen: RECT,
        anchor: RECT,
        edge: DockEdge,
        scale: f32,
        count: usize,
        show_media: bool,
        media_style: MediaCardStyle,
    ) -> Self {
        let gap = (10.0 * scale) as i32;
        // On a side dock the row of previews sits beside the icon, in the
        // width left between the dock and the far side of the screen.
        let room = match edge {
            DockEdge::Bottom => screen.right - screen.left,
            DockEdge::Left => screen.right - anchor.right - gap,
            DockEdge::Right => anchor.left - gap - screen.left,
        };
        let available = (room as f32 - 32.0 * scale).max(1.0);
        let per_page = (((available - 2.0 * PADDING * scale + GAP * scale)
            / ((CARD_WIDTH + GAP) * scale)) as usize)
            .clamp(1, 5);
        let (width, height, cards_rect, media_rect, cards) = if count > 0 {
            let shown = count.min(per_page);
            let header = if count > per_page { HEADER } else { 0.0 };
            let card_width = (CARD_WIDTH * scale).min((available - 2.0 * PADDING * scale).max(1.0));
            let cards_w = (2.0 * PADDING * scale
                + shown as f32 * card_width
                + shown.saturating_sub(1) as f32 * GAP * scale)
                .ceil() as i32;
            let cards_h = ((2.0 * PADDING + header + CARD_HEIGHT) * scale).ceil() as i32;
            if show_media {
                let min_w = (MEDIA_MIN_WIDTH.min(media_style.width_px) * scale).ceil() as i32;
                let max_w =
                    (media_style.width_px.clamp(280.0, MEDIA_MAX_WIDTH) * scale).ceil() as i32;
                let media_w = cards_w
                    .clamp(min_w, max_w)
                    .min(available.floor() as i32)
                    .max(1);
                let media_h = (media_style.height_px * scale).ceil() as i32;
                let gap_y = (MEDIA_GAP * scale).round() as i32;
                let width = cards_w.max(media_w);
                let height = cards_h + gap_y + media_h;
                let cards_left = (width - cards_w) / 2;
                let media_left = (width - media_w) / 2;
                let cards = (0..shown)
                    .map(|index| {
                        let x = cards_left as f32
                            + PADDING * scale
                            + index as f32 * (card_width + GAP * scale);
                        let y = (PADDING + header) * scale;
                        RECT {
                            left: x.round() as i32,
                            top: y.round() as i32,
                            right: (x + card_width).round() as i32,
                            bottom: (y + CARD_HEIGHT * scale).round() as i32,
                        }
                    })
                    .collect();
                (
                    width,
                    height,
                    Some(RECT {
                        left: cards_left,
                        top: 0,
                        right: cards_left + cards_w,
                        bottom: cards_h,
                    }),
                    Some(RECT {
                        left: media_left,
                        top: cards_h + gap_y,
                        right: media_left + media_w,
                        bottom: height,
                    }),
                    cards,
                )
            } else {
                let cards = (0..shown)
                    .map(|index| {
                        let x = PADDING * scale + index as f32 * (card_width + GAP * scale);
                        let y = (PADDING + header) * scale;
                        RECT {
                            left: x.round() as i32,
                            top: y.round() as i32,
                            right: (x + card_width).round() as i32,
                            bottom: (y + CARD_HEIGHT * scale).round() as i32,
                        }
                    })
                    .collect();
                (
                    cards_w,
                    cards_h,
                    Some(RECT {
                        left: 0,
                        top: 0,
                        right: cards_w,
                        bottom: cards_h,
                    }),
                    None,
                    cards,
                )
            }
        } else if show_media {
            let media_w = ((media_style.width_px * scale).ceil() as i32)
                .min(available.floor() as i32)
                .max(1);
            let media_h = (media_style.height_px * scale).ceil() as i32;
            (
                media_w,
                media_h,
                None,
                Some(RECT {
                    left: 0,
                    top: 0,
                    right: media_w,
                    bottom: media_h,
                }),
                Vec::new(),
            )
        } else {
            let empty = (2.0 * PADDING * scale).ceil() as i32;
            (empty, empty, None, None, Vec::new())
        };
        let middle_y = (anchor.top + (anchor.bottom - anchor.top) / 2) - height / 2;
        let beside_top = middle_y.clamp(screen.top, (screen.bottom - height).max(screen.top));
        let (left, top) = match edge {
            DockEdge::Bottom => (
                ((anchor.left + (anchor.right - anchor.left) / 2) - width / 2)
                    .clamp(screen.left, (screen.right - width).max(screen.left)),
                (anchor.top - height - gap).max(screen.top),
            ),
            DockEdge::Left => ((anchor.right + gap).min(screen.right - width), beside_top),
            DockEdge::Right => ((anchor.left - gap - width).max(screen.left), beside_top),
        };
        let media_buttons = media_rect.map_or([RECT::default(); 3], |mr| {
            let btn = (MEDIA_BTN_SIZE * scale).round() as i32;
            let btn_gap = (MEDIA_BTN_GAP * scale).round() as i32;
            let pad_right = (8.0 * scale).round() as i32;
            let btn_top = mr.top + ((mr.bottom - mr.top) - btn) / 2;
            let next_left = (mr.right - pad_right - btn).max(mr.left);
            let play_left = (next_left - btn_gap - btn).max(mr.left);
            let prev_left = (play_left - btn_gap - btn).max(mr.left);
            let make = |l: i32| RECT {
                left: l,
                top: btn_top,
                right: l + btn,
                bottom: btn_top + btn,
            };
            [make(prev_left), make(play_left), make(next_left)]
        });
        Self {
            screen,
            bounds: RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            },
            cards_rect,
            media_rect,
            media_buttons,
            cards,
            per_page,
            edge,
        }
    }

    fn hit_media_button(&self, point: POINT) -> Option<media::Control> {
        self.media_rect?;
        const CONTROLS: [media::Control; 3] = [
            media::Control::Previous,
            media::Control::PlayPause,
            media::Control::Next,
        ];
        self.media_buttons
            .iter()
            .zip(CONTROLS)
            .find_map(|(&rect, control)| contains(rect, point).then_some(control))
    }

    fn hit(&self, point: POINT) -> Option<usize> {
        self.cards.iter().position(|rect| contains(*rect, point))
    }

    fn hit_close(&self, point: POINT, scale: f32) -> Option<usize> {
        self.cards.iter().position(|rect| {
            let card_rect = muelle_core::layout::Rect {
                x: rect.left as f32,
                y: rect.top as f32,
                width: (rect.right - rect.left) as f32,
                height: (rect.bottom - rect.top) as f32,
            };
            let bounds = muelle_core::preview::close_button_bounds(card_rect, scale);
            muelle_core::preview::contains(
                bounds.hit,
                muelle_core::preview::Point {
                    x: point.x as f32,
                    y: point.y as f32,
                },
            )
        })
    }

    fn keeps_open(&self, anchor: RECT, point: POINT) -> bool {
        if contains(self.bounds, point) || contains(anchor, point) {
            return true;
        }
        // Widen towards the whole picker: a diagonal path to an outer card
        // must stay connected, even when the picker is clamped to a screen edge.
        // The narrow end still belongs only to the source icon.
        match self.edge {
            DockEdge::Bottom => in_handoff(
                (point.x, point.y),
                (anchor.left, anchor.right),
                (self.bounds.left, self.bounds.right),
                (anchor.top, self.bounds.bottom),
            ),
            DockEdge::Left => in_handoff(
                (point.y, point.x),
                (anchor.top, anchor.bottom),
                (self.bounds.top, self.bounds.bottom),
                (anchor.right, self.bounds.left),
            ),
            DockEdge::Right => in_handoff(
                (point.y, point.x),
                (anchor.top, anchor.bottom),
                (self.bounds.top, self.bounds.bottom),
                (anchor.left, self.bounds.right),
            ),
        }
    }
}

fn in_handoff(
    point: (i32, i32),
    source: (i32, i32),
    picker: (i32, i32),
    faces: (i32, i32),
) -> bool {
    let distance = f64::from(faces.1) - f64::from(faces.0);
    if distance == 0.0 {
        return false;
    }
    let t = (f64::from(point.1) - f64::from(faces.0)) / distance;
    if !(0.0..=1.0).contains(&t) {
        return false;
    }
    let left = f64::from(source.0) + (f64::from(picker.0) - f64::from(source.0)) * t;
    let right = f64::from(source.1) + (f64::from(picker.1) - f64::from(source.1)) * t;
    f64::from(point.0) >= left && f64::from(point.0) < right
}

fn contains(rect: RECT, point: POINT) -> bool {
    point.x >= rect.left && point.x < rect.right && point.y >= rect.top && point.y < rect.bottom
}

/// The thumbnail starts below the shared title/close-button row.
fn thumbnail_top_inset(scale: f32) -> f32 {
    let close = muelle_core::preview::close_button_bounds(
        muelle_core::layout::Rect {
            x: 0.0,
            y: 0.0,
            width: CARD_WIDTH,
            height: CARD_HEIGHT,
        },
        scale,
    );
    (CAPTION_HEIGHT * scale)
        .max(close.visual.y + close.visual.height + CLOSE_BUTTON_GAP * scale.max(0.5))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultiWindowAction {
    Activate(isize),
    Close(isize),
    Media(u64, media::Control),
}

struct Card {
    root: ContainerVisual,
    highlight: SpriteVisual,
    close_btn: SpriteVisual,
    close_normal_brush: CompositionSurfaceBrush,
    close_hover_brush: CompositionSurfaceBrush,
}

pub struct MultiWindowView {
    pub app_id: String,
    hwnd: HWND,
    target: Option<DesktopWindowTarget>,
    thumbnails: Thumbnails,
    windows: Vec<isize>,
    media: Option<media::SessionInfo>,
    media_radius_px: f32,
    layout: MultiWindowLayout,
    anchor: RECT,
    scale: f32,
    theme: Theme,
    page: usize,
    cards: Vec<Card>,
    media_pill: Option<ContainerVisual>,
    media_highlights: [Option<SpriteVisual>; 3],
    opened: Instant,
    animated: bool,
    left_at: Option<Instant>,
    pressed: Option<usize>,
    close_hovered: Option<usize>,
    close_pressed: Option<usize>,
    media_hovered: Option<media::Control>,
    media_pressed: Option<media::Control>,
    mouse_was_down: bool,
    foreground: isize,
    peek_dwell: peek::Dwell,
    peek: Option<peek::Preview>,
    /// The card lit when the opened view was last drawn. Once open, only that
    /// changes what it shows, so a tick that finds it the same touches
    /// nothing: no composition batch and no DWM work while the view rests.
    drawn: Option<Option<usize>>,
}

/// Where the view opens: the app's icon and display, and the screen edge
/// the dock is on.
pub struct Anchor {
    pub icon: RECT,
    pub screen: RECT,
    pub edge: DockEdge,
}

impl MultiWindowView {
    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        if let Some(target) = &self.target {
            gfx.refresh_backdrops(&target.Root()?.cast()?)?;
        }
        Ok(())
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn show(
        gfx: &Gfx,
        app_id: String,
        windows: Vec<isize>,
        at: &Anchor,
        scale: f32,
        theme: Theme,
    ) -> Result<Self> {
        Self::show_with_media(gfx, app_id, windows, None, at, scale, theme)
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub fn show_with_media(
        gfx: &Gfx,
        app_id: String,
        windows: Vec<isize>,
        media: Option<media::SessionInfo>,
        at: &Anchor,
        scale: f32,
        theme: Theme,
    ) -> Result<Self> {
        Self::show_with_media_style(
            gfx,
            app_id,
            windows,
            media,
            at,
            scale,
            theme,
            MediaCardStyle::default(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn show_with_media_style(
        gfx: &Gfx,
        app_id: String,
        windows: Vec<isize>,
        media: Option<media::SessionInfo>,
        at: &Anchor,
        scale: f32,
        theme: Theme,
        media_style: MediaCardStyle,
    ) -> Result<Self> {
        // SAFETY: Class and window belong to this UI thread. Once created,
        // `view` owns the HWND even if subsequent graphics setup fails.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None)?;
            let class = w!("MuelleMultiWindowView");
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(multi_window_view_proc),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class,
                ..Default::default()
            });
            CreateWindowExW(
                WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                class,
                w!("Muelle window previews"),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )?
        };
        let mut view = Self {
            app_id,
            hwnd,
            target: None,
            thumbnails: Thumbnails::new(hwnd),
            layout: MultiWindowLayout::with_media_style(
                at.screen,
                at.icon,
                at.edge,
                scale,
                windows.len(),
                media.is_some(),
                media_style,
            ),
            windows,
            media,
            media_radius_px: media_style.radius_px,
            anchor: at.icon,
            scale,
            theme,
            page: 0,
            cards: Vec::new(),
            media_pill: None,
            media_highlights: [None, None, None],
            opened: Instant::now(),
            drawn: None,
            animated: animations_enabled(),
            left_at: None,
            pressed: None,
            close_hovered: None,
            close_pressed: None,
            media_hovered: None,
            media_pressed: None,
            mouse_was_down: false,
            foreground: tracker::foreground_window(),
            peek_dwell: peek::Dwell::default(),
            peek: None,
        };
        // Match the dock's native backdrop setup. Older Windows versions can
        // reject the attribute; their theme already supplies an opaque tint.
        let enable = BOOL::from(true);
        unsafe {
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_HOSTBACKDROPBRUSH,
                (&raw const enable).cast(),
                size_of::<BOOL>() as u32,
            );
        }
        // SAFETY: This process owns the top-level destination window.
        view.target = Some(unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)?
        });
        view.rebuild(gfx)?;
        let bounds = view.layout.bounds;
        // SAFETY: Show our window without stealing focus from the active app.
        unsafe {
            SetWindowPos(
                hwnd,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
            SetTimer(Some(hwnd), TIMER, 16, None);
        }
        view.update()?;
        Ok(view)
    }

    pub fn matches(&self, windows: &[isize]) -> bool {
        self.windows.len() == windows.len()
            && self.windows.iter().all(|hwnd| windows.contains(hwnd))
    }

    fn local_cursor(&self) -> Result<POINT> {
        let mut point = POINT::default();
        // SAFETY: Valid output buffer for a read-only query.
        unsafe {
            GetCursorPos(&mut point)?;
        }
        point.x -= self.layout.bounds.left;
        point.y -= self.layout.bounds.top;
        Ok(point)
    }

    fn rebuild(&mut self, gfx: &Gfx) -> Result<()> {
        self.clear_peek();
        // A page or window-list change invalidates card indices. A release
        // after that change must not activate/close a different session.
        self.pressed = None;
        self.close_pressed = None;
        self.close_hovered = None;
        self.media_pressed = None;
        self.media_hovered = None;
        self.media_pill = None;
        self.media_highlights = [None, None, None];
        let c = &gfx.compositor;
        let root = c.CreateContainerVisual()?;
        let layers = root.Children()?;
        let ink = if self.theme.light {
            Ink::Dark
        } else {
            Ink::Light
        };
        self.cards.clear();
        if let Some(cr) = self.layout.cards_rect {
            let cards_width = (cr.right - cr.left) as f32;
            let cards_height = (cr.bottom - cr.top) as f32;
            let panel = self.theme.panel(
                gfx,
                Vector2 {
                    X: cards_width,
                    Y: cards_height,
                },
                18.0 * self.scale,
                self.scale,
            )?;
            panel.SetOffset(Vector3 {
                X: cr.left as f32,
                Y: cr.top as f32,
                Z: 0.0,
            })?;
            layers.InsertAtTop(&panel)?;
            if self.windows.len() > self.layout.per_page {
                let heading = format!(
                    "{}–{} / {}",
                    self.page + 1,
                    (self.page + self.layout.per_page).min(self.windows.len()),
                    self.windows.len()
                );
                let label = gfx.text_brush(&heading, self.scale, true, ink)?;
                let header = c.CreateSpriteVisual()?;
                header.SetBrush(&label.brush)?;
                header.SetSize(Vector2 {
                    X: label.width.min(cards_width - 2.0 * PADDING * self.scale),
                    Y: label.height,
                })?;
                header.SetOffset(Vector3 {
                    X: cr.left as f32 + PADDING * self.scale,
                    Y: cr.top as f32 + PADDING * self.scale,
                    Z: 0.0,
                })?;
                layers.InsertAtTop(&header)?;
            }
            let shown = &self.windows
                [self.page..(self.page + self.layout.per_page).min(self.windows.len())];
            self.thumbnails.sync(shown);
            for (&hwnd, rect) in shown.iter().zip(&self.layout.cards) {
                let card = c.CreateContainerVisual()?;
                let size = Vector2 {
                    X: (rect.right - rect.left) as f32,
                    Y: (rect.bottom - rect.top) as f32,
                };
                card.SetSize(size)?;
                let shape = c.CreateRoundedRectangleGeometry()?;
                shape.SetSize(size)?;
                shape.SetCornerRadius(Vector2 {
                    X: muelle_core::preview::PREVIEW_CARD_CORNER_RADIUS * self.scale,
                    Y: muelle_core::preview::PREVIEW_CARD_CORNER_RADIUS * self.scale,
                })?;
                card.SetClip(&c.CreateGeometricClipWithGeometry(&shape)?)?;
                let background = c.CreateSpriteVisual()?;
                background.SetSize(size)?;
                background.SetBrush(&c.CreateColorBrushWithColor(if self.theme.light {
                    Color {
                        A: 56,
                        R: 241,
                        G: 241,
                        B: 244,
                    }
                } else {
                    Color {
                        A: 40,
                        R: 38,
                        G: 38,
                        B: 43,
                    }
                })?)?;
                card.Children()?.InsertAtTop(&background)?;
                let highlight = c.CreateSpriteVisual()?;
                highlight.SetSize(size)?;
                highlight.SetBrush(&c.CreateColorBrushWithColor(Color {
                    A: 75,
                    R: 80,
                    G: 150,
                    B: 255,
                })?)?;
                highlight.SetOpacity(0.0)?;
                card.Children()?.InsertAtTop(&highlight)?;
                let title = tracker::title(hwnd);
                let title = if title.is_empty() {
                    text().new_window.replace('&', "")
                } else {
                    title
                };
                let close_bounds = muelle_core::preview::close_button_bounds(
                    muelle_core::layout::Rect {
                        x: 0.0,
                        y: 0.0,
                        width: size.X,
                        height: size.Y,
                    },
                    self.scale,
                );
                let label = gfx.text_brush_fitted(
                    &title,
                    self.scale,
                    13.0,
                    false,
                    ink,
                    (close_bounds.hit.x - (CAPTION_INSET + CLOSE_BUTTON_GAP) * self.scale).max(1.0),
                )?;
                let caption = c.CreateSpriteVisual()?;
                caption.SetBrush(&label.brush)?;
                caption.SetSize(Vector2 {
                    X: label.width,
                    Y: label.height,
                })?;
                caption.SetOffset(Vector3 {
                    X: CAPTION_INSET * self.scale,
                    Y: ((CAPTION_HEIGHT * self.scale - label.height) / 2.0).round(),
                    Z: 0.0,
                })?;
                card.Children()?.InsertAtTop(&caption)?;

                let (close_btn, close_normal_brush, close_hover_brush) = {
                    let card_rect = muelle_core::layout::Rect {
                        x: 0.0,
                        y: 0.0,
                        width: size.X,
                        height: size.Y,
                    };
                    let btn_bounds =
                        muelle_core::preview::close_button_bounds(card_rect, self.scale);
                    let btn_side = btn_bounds.visual.width as u32;
                    let normal_brush = gfx.close_button_brush(btn_side, false, self.theme.light)?;
                    let hover_brush = gfx.close_button_brush(btn_side, true, self.theme.light)?;

                    let btn_visual = c.CreateSpriteVisual()?;
                    btn_visual.SetBrush(&normal_brush)?;
                    btn_visual.SetSize(Vector2 {
                        X: btn_bounds.visual.width,
                        Y: btn_bounds.visual.height,
                    })?;
                    btn_visual.SetOffset(Vector3 {
                        X: btn_bounds.visual.x,
                        Y: btn_bounds.visual.y,
                        Z: 0.0,
                    })?;
                    btn_visual.SetOpacity(0.0)?;
                    card.Children()?.InsertAtTop(&btn_visual)?;

                    (btn_visual, normal_brush, hover_brush)
                };

                layers.InsertAtTop(&card)?;
                self.cards.push(Card {
                    root: card,
                    highlight,
                    close_btn,
                    close_normal_brush,
                    close_hover_brush,
                });
            }
        } else {
            self.thumbnails.sync(&[]);
        }
        if let (Some(mr), Some(session)) = (self.layout.media_rect, self.media.clone()) {
            self.rebuild_media_pill(gfx, &layers, mr, &session, ink)?;
        }
        let mut cursor_zones: Vec<(RECT, crate::cursor::HoverCursor)> = self
            .layout
            .cards
            .iter()
            .map(|&rect| (rect, crate::cursor::HoverCursor::Hand))
            .collect();
        if self.layout.media_rect.is_some() {
            const CONTROLS: [media::Control; 3] = [
                media::Control::Previous,
                media::Control::PlayPause,
                media::Control::Next,
            ];
            for (&rect, control) in self.layout.media_buttons.iter().zip(CONTROLS) {
                let supported = self.media.as_ref().is_some_and(|s| match control {
                    media::Control::Previous => s.previous,
                    media::Control::PlayPause => s.toggle,
                    media::Control::Next => s.next,
                });
                if supported {
                    cursor_zones.push((rect, crate::cursor::HoverCursor::Hand));
                }
            }
        }
        crate::cursor::set_zones(self.hwnd, cursor_zones);
        if let Some(target) = &self.target {
            target.SetRoot(&root)?;
        }
        self.opened = Instant::now();
        self.drawn = None;
        Ok(())
    }

    fn rebuild_media_pill(
        &mut self,
        gfx: &Gfx,
        layers: &windows::UI::Composition::VisualCollection,
        mr: RECT,
        session: &media::SessionInfo,
        ink: Ink,
    ) -> Result<()> {
        let c = &gfx.compositor;
        let width = (mr.right - mr.left) as f32;
        let height = (mr.bottom - mr.top) as f32;
        let radius = (self.media_radius_px * self.scale).min(height * 0.5);
        let accent = accent_color().unwrap_or(if self.theme.light {
            [0, 103, 192]
        } else {
            [96, 205, 255]
        });
        let pill_border = if self.theme.light {
            Color {
                A: 26,
                R: 0,
                G: 0,
                B: 0,
            }
        } else {
            Color {
                A: 34,
                R: 255,
                G: 255,
                B: 255,
            }
        };
        let accent_fill = Color {
            A: if self.theme.light { 38 } else { 54 },
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };
        let accent_border = Color {
            A: 130,
            R: accent[0],
            G: accent[1],
            B: accent[2],
        };

        let pill = c.CreateContainerVisual()?;
        pill.SetSize(Vector2 {
            X: width,
            Y: height,
        })?;
        pill.SetOffset(Vector3 {
            X: mr.left as f32,
            Y: mr.top as f32,
            Z: 0.0,
        })?;
        let pill_layers = pill.Children()?;
        let glass = self.theme.panel(
            gfx,
            Vector2 {
                X: width,
                Y: height,
            },
            radius,
            self.scale,
        )?;
        pill_layers.InsertAtTop(&glass)?;

        // Subtle crisp 1px outer rim for definition against wallpapers and previews.
        let rim_geom = c.CreateRoundedRectangleGeometry()?;
        rim_geom.SetOffset(Vector2::new(0.5, 0.5))?;
        rim_geom.SetSize(Vector2::new(
            (width - 1.0).max(1.0),
            (height - 1.0).max(1.0),
        ))?;
        rim_geom.SetCornerRadius(Vector2::new(radius, radius))?;
        let rim_shape = c.CreateSpriteShapeWithGeometry(&rim_geom)?;
        rim_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(pill_border)?)?;
        rim_shape.SetStrokeThickness(1.0)?;
        let rim_visual = c.CreateShapeVisual()?;
        rim_visual.SetSize(Vector2::new(width, height))?;
        rim_visual.Shapes()?.Append(&rim_shape)?;
        pill_layers.InsertAtTop(&rim_visual)?;

        // Compact squircle album artwork framed on the left edge.
        let art_side = (height - 14.0 * self.scale)
            .clamp(28.0 * self.scale, 36.0 * self.scale)
            .round();
        let art_x = (8.0 * self.scale).round();
        let art_y = ((height - art_side) / 2.0).round();
        let art_radius = (9.0 * self.scale).min(art_side * 0.5);
        if let Some(artwork) = &session.artwork {
            let art = c.CreateSpriteVisual()?;
            art.SetSize(Vector2 {
                X: art_side,
                Y: art_side,
            })?;
            art.SetOffset(Vector3 {
                X: art_x,
                Y: art_y,
                Z: 0.0,
            })?;
            let clip_geo = c.CreateRoundedRectangleGeometry()?;
            clip_geo.SetSize(Vector2 {
                X: art_side,
                Y: art_side,
            })?;
            clip_geo.SetCornerRadius(Vector2 {
                X: art_radius,
                Y: art_radius,
            })?;
            art.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geo)?)?;
            art.SetBrush(&gfx.icon_brush(artwork, art_side as u32)?)?;
            pill_layers.InsertAtTop(&art)?;
        } else {
            let badge = c.CreateSpriteVisual()?;
            badge.SetSize(Vector2 {
                X: art_side,
                Y: art_side,
            })?;
            badge.SetOffset(Vector3 {
                X: art_x,
                Y: art_y,
                Z: 0.0,
            })?;
            let clip_geo = c.CreateRoundedRectangleGeometry()?;
            clip_geo.SetSize(Vector2 {
                X: art_side,
                Y: art_side,
            })?;
            clip_geo.SetCornerRadius(Vector2 {
                X: art_radius,
                Y: art_radius,
            })?;
            badge.SetClip(&c.CreateGeometricClipWithGeometry(&clip_geo)?)?;
            badge.SetBrush(&c.CreateColorBrushWithColor(accent_fill)?)?;
            pill_layers.InsertAtTop(&badge)?;
            let note = gfx.glyph_brush(&[('\u{E8D6}', 0.72)], self.scale, ink)?;
            let note_visual = c.CreateSpriteVisual()?;
            note_visual.SetBrush(&note.brush)?;
            note_visual.SetSize(Vector2 {
                X: note.width,
                Y: note.height,
            })?;
            note_visual.SetOffset(Vector3 {
                X: art_x + (art_side - note.width) / 2.0,
                Y: art_y + (art_side - note.height) / 2.0,
                Z: 0.0,
            })?;
            note_visual.SetOpacity(0.86)?;
            pill_layers.InsertAtTop(&note_visual)?;
        }

        let text_left = art_x + art_side + 9.0 * self.scale;
        let controls_left = (self.layout.media_buttons[0].left - mr.left) as f32;
        let text_avail = (controls_left - text_left - 6.0 * self.scale).max(24.0);
        let title_str = if session.title.trim().is_empty() {
            session.name.as_str()
        } else {
            session.title.as_str()
        };
        let subtitle_str = if !session.artist.trim().is_empty() {
            session.artist.as_str()
        } else if !session.title.trim().is_empty() {
            session.name.as_str()
        } else {
            ""
        };
        if !title_str.is_empty() {
            let title_brush =
                gfx.text_brush_fitted(title_str, self.scale, 11.4, true, ink, text_avail)?;
            let title_visual = c.CreateSpriteVisual()?;
            title_visual.SetBrush(&title_brush.brush)?;
            title_visual.SetSize(Vector2 {
                X: title_brush.width,
                Y: title_brush.height,
            })?;
            let y = if subtitle_str.is_empty() {
                (height - title_brush.height) / 2.0
            } else {
                (height * 0.5 - title_brush.height - 0.5 * self.scale).max(5.0 * self.scale)
            };
            title_visual.SetOffset(Vector3 {
                X: text_left,
                Y: y,
                Z: 0.0,
            })?;
            pill_layers.InsertAtTop(&title_visual)?;
        }
        if !subtitle_str.is_empty() {
            let sub_brush =
                gfx.text_brush_fitted(subtitle_str, self.scale, 9.8, false, ink, text_avail)?;
            let sub_visual = c.CreateSpriteVisual()?;
            sub_visual.SetBrush(&sub_brush.brush)?;
            sub_visual.SetSize(Vector2 {
                X: sub_brush.width,
                Y: sub_brush.height,
            })?;
            sub_visual.SetOffset(Vector3 {
                X: text_left,
                Y: (height * 0.5 + 1.0 * self.scale)
                    .min(height - sub_brush.height - 5.0 * self.scale),
                Z: 0.0,
            })?;
            sub_visual.SetOpacity(0.68)?;
            pill_layers.InsertAtTop(&sub_visual)?;
        }

        let controls = [
            (media::Control::Previous, '\u{E892}', session.previous),
            (
                media::Control::PlayPause,
                if session.playing {
                    '\u{E769}'
                } else {
                    '\u{E768}'
                },
                session.toggle,
            ),
            (media::Control::Next, '\u{E893}', session.next),
        ];
        for (idx, ((_control, glyph, enabled), rect)) in controls
            .into_iter()
            .zip(self.layout.media_buttons)
            .enumerate()
        {
            let bw = (rect.right - rect.left) as f32;
            let bh = (rect.bottom - rect.top) as f32;
            let bx = (rect.left - mr.left) as f32;
            let by = (rect.top - mr.top) as f32;
            let btn_clip = c.CreateRoundedRectangleGeometry()?;
            btn_clip.SetSize(Vector2 { X: bw, Y: bh })?;
            btn_clip.SetCornerRadius(Vector2 {
                X: bw / 2.0,
                Y: bh / 2.0,
            })?;
            if idx == 1 {
                let circle_geom = c.CreateRoundedRectangleGeometry()?;
                circle_geom.SetOffset(Vector2::new(0.5, 0.5))?;
                circle_geom.SetSize(Vector2::new((bw - 1.0).max(1.0), (bh - 1.0).max(1.0)))?;
                circle_geom.SetCornerRadius(Vector2::new(bw * 0.5, bh * 0.5))?;
                let circle_shape = c.CreateSpriteShapeWithGeometry(&circle_geom)?;
                circle_shape.SetFillBrush(&c.CreateColorBrushWithColor(accent_fill)?)?;
                circle_shape.SetStrokeBrush(&c.CreateColorBrushWithColor(accent_border)?)?;
                circle_shape.SetStrokeThickness(1.0)?;
                let circle = c.CreateShapeVisual()?;
                circle.SetSize(Vector2::new(bw, bh))?;
                circle.SetOffset(Vector3::new(bx, by, 0.0))?;
                circle.Shapes()?.Append(&circle_shape)?;
                pill_layers.InsertAtTop(&circle)?;
            }
            let hover = c.CreateSpriteVisual()?;
            hover.SetSize(Vector2 { X: bw, Y: bh })?;
            hover.SetOffset(Vector3 {
                X: bx,
                Y: by,
                Z: 0.0,
            })?;
            hover.SetClip(&c.CreateGeometricClipWithGeometry(&btn_clip)?)?;
            hover.SetBrush(&c.CreateColorBrushWithColor(if self.theme.light {
                Color {
                    A: 30,
                    R: 18,
                    G: 22,
                    B: 28,
                }
            } else {
                Color {
                    A: 38,
                    R: 255,
                    G: 255,
                    B: 255,
                }
            })?)?;
            hover.SetOpacity(0.0)?;
            pill_layers.InsertAtTop(&hover)?;
            self.media_highlights[idx] = Some(hover);

            let glyph_scale = if idx == 1 { 0.64 } else { 0.66 };
            let glyph_brush = gfx.glyph_brush(&[(glyph, glyph_scale)], self.scale, ink)?;
            let glyph_visual = c.CreateSpriteVisual()?;
            glyph_visual.SetBrush(&glyph_brush.brush)?;
            glyph_visual.SetSize(Vector2 {
                X: glyph_brush.width,
                Y: glyph_brush.height,
            })?;
            glyph_visual.SetOffset(Vector3 {
                X: bx + (bw - glyph_brush.width) / 2.0,
                Y: by + (bh - glyph_brush.height) / 2.0,
                Z: 0.0,
            })?;
            glyph_visual.SetOpacity(if enabled { 0.94 } else { 0.28 })?;
            pill_layers.InsertAtTop(&glyph_visual)?;
        }

        layers.InsertAtTop(&pill)?;
        self.media_pill = Some(pill);
        Ok(())
    }

    fn update(&mut self) -> Result<()> {
        self.update_at(self.local_cursor()?)
    }

    fn update_at(&mut self, cursor: POINT) -> Result<()> {
        let elapsed = self.opened.elapsed().as_secs_f32();
        let progress = if self.animated {
            (elapsed / OPEN_SECONDS).min(1.0)
        } else {
            1.0
        };
        let eased = 1.0 - (1.0 - progress).powi(3);
        let hovered = self.layout.hit(cursor);
        let close_hovered = self.layout.hit_close(cursor, self.scale);
        let media_hovered = self.enabled_media_hit(cursor);
        if progress >= 1.0
            && self.drawn == Some(hovered)
            && self.close_hovered == close_hovered
            && self.media_hovered == media_hovered
        {
            return Ok(());
        }
        self.close_hovered = close_hovered;
        self.media_hovered = media_hovered;
        let center = (self.anchor.left + (self.anchor.right - self.anchor.left) / 2
            - self.layout.bounds.left) as f32;
        let travel = (1.0 - eased) * 36.0 * self.scale;
        if let (Some(pill), Some(mr)) = (&self.media_pill, self.layout.media_rect) {
            let pill_travel = (1.0 - eased) * 20.0 * self.scale;
            let (px, py) = match self.layout.edge {
                DockEdge::Bottom => (mr.left as f32, mr.top as f32 + pill_travel),
                DockEdge::Left => (mr.left as f32 - pill_travel, mr.top as f32),
                DockEdge::Right => (mr.left as f32 + pill_travel, mr.top as f32),
            };
            pill.SetOffset(Vector3 {
                X: px,
                Y: py,
                Z: 0.0,
            })?;
            pill.SetOpacity(eased)?;
            for (highlight, control) in self.media_highlights.iter().zip([
                media::Control::Previous,
                media::Control::PlayPause,
                media::Control::Next,
            ]) {
                if let Some(visual) = highlight {
                    visual.SetOpacity(if media_hovered == Some(control) {
                        1.0
                    } else {
                        0.0
                    })?;
                }
            }
        }
        for (index, (card, rect)) in self.cards.iter().zip(&self.layout.cards).enumerate() {
            let width = (rect.right - rect.left) as f32;
            // Above a bottom dock the cards fan out of the icon and rise; beside
            // a side dock they slide out of it.
            let (x, y) = match self.layout.edge {
                DockEdge::Bottom => {
                    let start_x = center - width / 2.0;
                    (
                        start_x + (rect.left as f32 - start_x) * eased,
                        rect.top as f32 + travel,
                    )
                }
                DockEdge::Left => (rect.left as f32 - travel, rect.top as f32),
                DockEdge::Right => (rect.left as f32 + travel, rect.top as f32),
            };
            card.root.SetOffset(Vector3 { X: x, Y: y, Z: 0.0 })?;
            card.root.SetOpacity(eased)?;
            card.highlight
                .SetOpacity(if hovered == Some(index) { 1.0 } else { 0.0 })?;
            card.close_btn.SetBrush(if close_hovered == Some(index) {
                &card.close_hover_brush
            } else {
                &card.close_normal_brush
            })?;
            card.close_btn
                .SetOpacity(if hovered == Some(index) { 1.0 } else { 0.0 })?;
            if let Some(&hwnd) = self.windows.get(self.page + index) {
                self.thumbnails.place_preview(
                    hwnd,
                    RECT {
                        left: (x + PREVIEW_INSET * self.scale).round() as i32,
                        top: (y + thumbnail_top_inset(self.scale)).round() as i32,
                        right: (x + width - PREVIEW_INSET * self.scale).round() as i32,
                        bottom: (y + (CARD_HEIGHT - PREVIEW_INSET) * self.scale).round() as i32,
                    },
                    (255.0 * eased) as u8,
                );
            }
        }
        self.drawn = (progress >= 1.0).then_some(hovered);
        // Run quickly only during the opening view animation. Nothing is polled
        // when the popup is closed, and thumbnail pixels are maintained by DWM.
        unsafe {
            SetTimer(
                Some(self.hwnd),
                TIMER,
                if progress < 1.0 { 16 } else { 60 },
                None,
            );
        }
        Ok(())
    }

    /// Returns false after Escape, an outside click, or leaving the view/icon bridge.
    pub fn tick(&mut self, remembered: &std::collections::HashMap<isize, RECT>) -> Result<bool> {
        let foreground = tracker::foreground_window();
        let mut point = POINT::default();
        // SAFETY: Read-only pointer/key state queries; no global input hook.
        let (escape, mouse_down) = unsafe {
            if let Err(error) = GetCursorPos(&mut point) {
                self.clear_peek();
                return Err(error.into());
            }
            (
                GetAsyncKeyState(i32::from(VK_ESCAPE.0)) < 0,
                app::primary_button_down(),
            )
        };
        let now = Instant::now();
        match self.tick_at(point, foreground, escape, mouse_down, now) {
            Ok(true) => {}
            result => {
                self.clear_peek();
                return result;
            }
        }
        self.sync_peek_at(point, now, remembered);
        Ok(true)
    }

    fn clear_peek(&mut self) {
        self.peek = None;
        self.peek_dwell = peek::Dwell::default();
    }

    fn sync_peek_at(
        &mut self,
        point: POINT,
        now: Instant,
        remembered: &std::collections::HashMap<isize, RECT>,
    ) {
        let local = POINT {
            x: point.x - self.layout.bounds.left,
            y: point.y - self.layout.bounds.top,
        };
        let settled = !self.animated || self.opened.elapsed().as_secs_f32() >= OPEN_SECONDS;
        let target =
            (settled && !self.mouse_was_down && self.layout.hit_close(local, self.scale).is_none())
                .then(|| self.layout.hit(local))
                .flatten()
                .and_then(|index| self.windows.get(self.page + index).copied());
        if self.peek_dwell.target(target, now) {
            self.peek = None;
        }
        if let Some(source) = self.peek_dwell.due(now) {
            // This optional visual must not close the picker on unsupported or
            // protected windows. A failed source is retried only after re-entry.
            self.peek =
                peek::Preview::show(source, self.hwnd, remembered.get(&source).copied()).ok();
        }
    }

    fn tick_at(
        &mut self,
        point: POINT,
        foreground: isize,
        escape: bool,
        mouse_down: bool,
        now: Instant,
    ) -> Result<bool> {
        if foreground != self.foreground {
            self.clear_peek();
            return Ok(false);
        }
        let inside = self.layout.keeps_open(self.anchor, point);
        if escape || (mouse_down && !self.mouse_was_down && !inside) {
            self.clear_peek();
            return Ok(false);
        }
        self.mouse_was_down = mouse_down;
        if inside {
            self.left_at = None;
        } else if now.saturating_duration_since(*self.left_at.get_or_insert(now)) >= LEAVE_DELAY {
            self.clear_peek();
            return Ok(false);
        }
        self.update_at(POINT {
            x: point.x - self.layout.bounds.left,
            y: point.y - self.layout.bounds.top,
        })?;
        Ok(true)
    }

    pub fn press(&mut self) -> Result<()> {
        self.press_at(self.local_cursor()?);
        Ok(())
    }

    fn enabled_media_hit(&self, point: POINT) -> Option<media::Control> {
        let control = self.layout.hit_media_button(point)?;
        let session = self.media.as_ref()?;
        let enabled = match control {
            media::Control::Previous => session.previous,
            media::Control::PlayPause => session.toggle,
            media::Control::Next => session.next,
        };
        enabled.then_some(control)
    }

    fn press_at(&mut self, point: POINT) {
        self.clear_peek();
        if let Some(control) = self.enabled_media_hit(point) {
            self.media_pressed = Some(control);
            self.close_pressed = None;
            self.pressed = None;
            return;
        }
        self.media_pressed = None;
        // Do not select a card while it is still moving past another card.
        if !self.animated || self.opened.elapsed().as_secs_f32() >= OPEN_SECONDS {
            if let Some(index) = self.layout.hit_close(point, self.scale) {
                self.close_pressed = Some(index);
                self.pressed = None;
                return;
            }
            self.close_pressed = None;
            self.pressed = self.layout.hit(point);
        } else {
            self.close_pressed = None;
            self.pressed = None;
        }
    }

    pub fn release(&mut self) -> Result<Option<MultiWindowAction>> {
        Ok(self.release_at(self.local_cursor()?))
    }

    fn release_at(&mut self, point: POINT) -> Option<MultiWindowAction> {
        if let Some(pressed_media) = self.media_pressed.take()
            && self.enabled_media_hit(point) == Some(pressed_media)
            && let Some(session) = &self.media
        {
            return Some(MultiWindowAction::Media(session.id, pressed_media));
        }
        if let Some(pressed_close) = self.close_pressed.take()
            && self.layout.hit_close(point, self.scale) == Some(pressed_close)
        {
            return self
                .windows
                .get(self.page + pressed_close)
                .copied()
                .map(MultiWindowAction::Close);
        }
        let hit = self.layout.hit(point);
        self.pressed
            .take()
            .filter(|pressed| Some(*pressed) == hit)
            .and_then(|index| self.windows.get(self.page + index).copied())
            .map(MultiWindowAction::Activate)
    }

    pub fn middle_click(&mut self) -> Result<Option<isize>> {
        self.clear_peek();
        let point = self.local_cursor()?;
        let hit = self.layout.hit(point);
        Ok(hit.and_then(|index| self.windows.get(self.page + index).copied()))
    }

    pub fn sync_windows(&mut self, gfx: &Gfx, windows: Vec<isize>) -> Result<bool> {
        self.clear_peek();
        self.windows = windows;
        if self.windows.is_empty() && self.media.is_none() {
            return Ok(false);
        }
        self.relayout(gfx)?;
        Ok(true)
    }

    pub fn sync_media(&mut self, gfx: &Gfx, media: Option<media::SessionInfo>) -> Result<bool> {
        let same = match (&self.media, &media) {
            (Some(a), Some(b)) => a.same_visual(b),
            (None, None) => true,
            _ => false,
        };
        if same {
            return Ok(!self.windows.is_empty() || self.media.is_some());
        }
        self.media = media;
        if self.windows.is_empty() && self.media.is_none() {
            return Ok(false);
        }
        self.relayout(gfx)?;
        Ok(true)
    }

    fn relayout(&mut self, gfx: &Gfx) -> Result<()> {
        if self.windows.is_empty() {
            self.page = 0;
        } else if self.page >= self.windows.len() {
            self.page = self.page.saturating_sub(self.layout.per_page);
        }
        self.layout = MultiWindowLayout::with_media(
            self.layout.screen,
            self.anchor,
            self.layout.edge,
            self.scale,
            self.windows.len(),
            self.media.is_some(),
        );
        let bounds = self.layout.bounds;
        unsafe {
            SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                bounds.left,
                bounds.top,
                bounds.right - bounds.left,
                bounds.bottom - bounds.top,
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            )?;
        }
        self.rebuild(gfx)?;
        self.update()?;
        Ok(())
    }

    pub fn remove_window(&mut self, gfx: &Gfx, hwnd: isize) -> Result<bool> {
        let mut windows = self.windows.clone();
        windows.retain(|&h| h != hwnd);
        self.sync_windows(gfx, windows)
    }

    pub fn scroll(&mut self, gfx: &Gfx, previous: bool) -> Result<()> {
        let page = if previous {
            self.page.saturating_sub(self.layout.per_page)
        } else {
            (self.page + self.layout.per_page).min(
                self.windows.len().saturating_sub(1) / self.layout.per_page * self.layout.per_page,
            )
        };
        if page != self.page {
            self.page = page;
            self.pressed = None;
            self.rebuild(gfx)?;
            self.update()?;
        }
        Ok(())
    }
}

impl Drop for MultiWindowView {
    fn drop(&mut self) {
        crate::cursor::clear(self.hwnd);
        self.clear_peek();
        // Release DWM relationships and composition target before the HWND.
        self.thumbnails.sync(&[]);
        self.target = None;
        unsafe {
            let _ = KillTimer(Some(self.hwnd), TIMER);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

unsafe extern "system" fn multi_window_view_proc(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
) -> LRESULT {
    match msg {
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_TIMER if w.0 == TIMER => app::multi_window_view_tick(),
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            return LRESULT(0);
        }
        WM_SETCURSOR => {
            if let Some(res) = crate::cursor::handle_set_cursor(hwnd, l) {
                return res;
            }
            return unsafe { DefWindowProcW(hwnd, msg, w, l) };
        }
        WM_LBUTTONDOWN => app::multi_window_view_press(),
        WM_LBUTTONUP => app::multi_window_view_release(),
        WM_MBUTTONUP => app::multi_window_view_middle_click(),
        WM_RBUTTONUP => app::multi_window_view_dismiss(),
        WM_MOUSEWHEEL => app::multi_window_view_scroll(((w.0 >> 16) as i16) > 0),
        _ => return unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thumbnail_starts_below_close_button_when_enabled() {
        for scale in [0.75, 1.0, 1.1, 1.25, 1.5, 2.0] {
            let close = muelle_core::preview::close_button_bounds(
                muelle_core::layout::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: CARD_WIDTH,
                    height: CARD_HEIGHT,
                },
                scale,
            );
            assert!(
                thumbnail_top_inset(scale)
                    >= close.visual.y + close.visual.height + CLOSE_BUTTON_GAP * scale
            );
        }
    }

    #[test]
    fn compact_picker_uses_one_header_row_and_keeps_cards_aligned() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 482,
            bottom: 800,
        };
        let anchor = RECT {
            left: 200,
            top: 700,
            right: 248,
            bottom: 748,
        };
        // Exactly enough width for two cards plus one gap and screen margins.
        let row = MultiWindowLayout::new(screen, anchor, DockEdge::Bottom, 1.0, 2);
        assert_eq!(row.per_page, 2);
        assert_eq!(row.cards[0].top, row.cards[1].top);
        assert_eq!(row.bounds.bottom - row.bounds.top, 164);
        assert_eq!(row.bounds.right - row.bounds.left, 450);
        assert!(thumbnail_top_inset(1.0) >= CAPTION_HEIGHT);
        for scale in [0.75, 1.0, 1.25, 1.5, 2.0] {
            let single = MultiWindowLayout::new(
                RECT {
                    right: 1920,
                    ..screen
                },
                anchor,
                DockEdge::Bottom,
                scale,
                1,
            );
            assert_eq!(
                single.bounds.bottom - single.bounds.top,
                ((CARD_HEIGHT + 2.0 * PADDING) * scale).ceil() as i32
            );
            let close = muelle_core::preview::close_button_bounds(
                muelle_core::layout::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: CARD_WIDTH * scale,
                    height: CARD_HEIGHT * scale,
                },
                scale,
            );
            assert!(close.hit.y + close.hit.height < thumbnail_top_inset(scale));
        }
    }

    #[test]
    #[ignore = "requires an interactive Windows desktop and DWM"]
    fn native_multi_window_view_should_page_select_without_focus_and_release_its_window()
    -> Result<()> {
        use windows::Win32::{
            System::WinRT::{
                CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
                DispatcherQueueOptions,
            },
            UI::WindowsAndMessaging::{
                GetForegroundWindow, IsWindow, IsWindowVisible, SW_SHOWNOACTIVATE, ShowWindow,
                WS_OVERLAPPEDWINDOW,
            },
        };
        struct Source(HWND);
        impl Drop for Source {
            fn drop(&mut self) {
                unsafe {
                    let _ = DestroyWindow(self.0);
                }
            }
        }
        // These blank windows belong to the test; no existing user window is
        // activated, moved, closed or used as a preview source.
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let foreground = unsafe { GetForegroundWindow() };
        let mut sources = Vec::new();
        for _ in 0..6 {
            let hwnd = unsafe {
                CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("Muelle preview test"),
                    WS_OVERLAPPEDWINDOW,
                    -32000,
                    -32000,
                    300,
                    180,
                    None,
                    None,
                    None,
                    None,
                )?
            };
            let source = Source(hwnd);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            }
            sources.push(source);
        }
        let windows: Vec<_> = sources.iter().map(|source| source.0.0 as isize).collect();
        let gfx = Gfx::new()?;
        // Four independent top-level sources expose four direct targets,
        // without having to cycle through the application's windows.
        let mut four = MultiWindowView::show(
            &gfx,
            "sessions".into(),
            windows[..4].to_vec(),
            &Anchor {
                icon: RECT {
                    left: -32000,
                    top: -31000,
                    right: -31940,
                    bottom: -30940,
                },
                screen: RECT {
                    left: -33000,
                    top: -33000,
                    right: -30000,
                    bottom: -30000,
                },
                edge: DockEdge::Bottom,
            },
            1.0,
            Theme::new(crate::appearance::current()),
        )?;
        four.animated = false;
        assert_eq!(four.layout.cards.len(), 4);
        let now = Instant::now();
        for (i, &hwnd) in windows[..4].iter().enumerate() {
            let rect = four.layout.cards[i];
            let point = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
            let screen_point = POINT {
                x: point.x + four.layout.bounds.left,
                y: point.y + four.layout.bounds.top,
            };
            assert!(four.tick_at(
                screen_point,
                four.foreground,
                false,
                false,
                now + Duration::from_secs(i as u64 * 10)
            )?);
            four.press_at(point);
            assert_eq!(
                four.release_at(point),
                Some(MultiWindowAction::Activate(hwnd))
            );
        }
        let first = four.layout.cards[0];
        let point = POINT {
            x: (first.left + first.right) / 2,
            y: (first.top + first.bottom) / 2,
        };
        four.press_at(point);
        four.sync_windows(&gfx, windows[1..4].to_vec())?;
        assert_eq!(
            four.release_at(point),
            None,
            "a changed list cancels the old press instead of selecting another session"
        );
        drop(four);
        let themes = crate::appearance::Material::ALL
            .into_iter()
            .flat_map(|material| {
                [(false, false), (false, true), (true, false), (true, true)].map(
                    |(light, glass)| {
                        Theme::new(crate::appearance::Look {
                            material,
                            light,
                            glass,
                        })
                    },
                )
            });
        for theme in themes {
            let mut view = MultiWindowView::show(
                &gfx,
                "test".into(),
                windows.clone(),
                &Anchor {
                    icon: RECT {
                        left: -31720,
                        top: -31400,
                        right: -31660,
                        bottom: -31330,
                    },
                    screen: RECT {
                        left: -32000,
                        top: -32000,
                        right: -31360,
                        bottom: -31280,
                    },
                    edge: DockEdge::Bottom,
                },
                1.0,
                theme,
            )?;
            view.animated = false;
            view.update_at(POINT { x: -1, y: -1 })?;
            for card in &view.cards {
                assert_eq!(card.close_btn.Opacity()?, 0.0);
            }
            let first = view.layout.cards[0];
            view.update_at(POINT {
                x: (first.left + first.right) / 2,
                y: (first.top + first.bottom) / 2,
            })?;
            for (index, card) in view.cards.iter().enumerate() {
                assert_eq!(
                    card.close_btn.Opacity()?,
                    if index == 0 { 1.0 } else { 0.0 }
                );
            }
            let bounds = view.layout.bounds;
            let source = view.anchor;
            let diagonal = POINT {
                x: ((source.left + source.right) / 2 + bounds.left + 18) / 2,
                y: (source.top + bounds.bottom) / 2,
            };
            assert!(
                diagonal.x < source.left,
                "exercise a diagonal outside the old icon-width bridge"
            );
            let now = Instant::now();
            assert!(view.tick_at(diagonal, view.foreground, false, false, now)?);
            assert!(
                view.tick_at(
                    diagonal,
                    view.foreground,
                    false,
                    false,
                    now + LEAVE_DELAY + Duration::from_secs(1)
                )?,
                "moving slowly to another card must not close the picker"
            );
            let outside = POINT {
                x: bounds.right + 100,
                y: bounds.bottom + 100,
            };
            let later = now + Duration::from_secs(2);
            assert!(view.tick_at(outside, view.foreground, false, false, later)?);
            assert!(!view.tick_at(outside, view.foreground, false, false, later + LEAVE_DELAY)?);
            assert!(view.tick_at(diagonal, view.foreground, false, false, later + LEAVE_DELAY)?);
            assert!(!view.tick_at(diagonal, view.foreground, true, false, later + LEAVE_DELAY)?);
            assert!(!view.tick_at(outside, view.foreground, false, true, later + LEAVE_DELAY)?);
            for (&source, rect) in windows.iter().zip(&view.layout.cards) {
                let image = view
                    .thumbnails
                    .placed_bounds(source)
                    .ok_or_else(|| anyhow::anyhow!("DWM did not place the preview"))?;
                assert_eq!(
                    image.bottom,
                    (rect.top as f32 + (CARD_HEIGHT - PREVIEW_INSET) * view.scale).round() as i32,
                    "each preview uses the body below the title row"
                );
                assert!(
                    image.top >= (rect.top as f32 + thumbnail_top_inset(view.scale)).round() as i32,
                    "the DWM thumbnail must leave room for the close button"
                );
            }
            let hwnd = view.hwnd;
            assert!(unsafe { IsWindowVisible(hwnd) }.as_bool());
            assert_eq!(
                unsafe { GetForegroundWindow() },
                foreground,
                "hover must not steal focus"
            );
            view.scroll(&gfx, false)?;
            let rect = view.layout.cards[0];
            let point = POINT {
                x: (rect.left + rect.right) / 2,
                y: (rect.top + rect.bottom) / 2,
            };
            view.press_at(point);
            assert_eq!(
                view.release_at(point),
                Some(MultiWindowAction::Activate(windows[view.layout.per_page]))
            );
            view.press_at(point);
            assert_eq!(
                view.release_at(POINT { x: 0, y: 0 }),
                None,
                "dragging off a card must cancel"
            );
            view.scroll(&gfx, true)?;
            view.press_at(point);
            assert_eq!(
                view.release_at(point),
                Some(MultiWindowAction::Activate(windows[0]))
            );
            let original_screen = view.layout.screen;
            let per_page = view.layout.per_page;
            let first = view.layout.cards[0];
            let close = muelle_core::preview::close_button_bounds(
                muelle_core::layout::Rect {
                    x: first.left as f32,
                    y: first.top as f32,
                    width: (first.right - first.left) as f32,
                    height: (first.bottom - first.top) as f32,
                },
                view.scale,
            );
            let close_point = POINT {
                x: (close.hit.x + close.hit.width / 2.0) as i32,
                y: (close.hit.y + close.hit.height / 2.0) as i32,
            };
            view.press_at(close_point);
            assert_eq!(
                view.release_at(close_point),
                Some(MultiWindowAction::Close(windows[0]))
            );
            view.press_at(close_point);
            view.scroll(&gfx, false)?;
            assert_eq!(
                view.release_at(close_point),
                None,
                "paging cancels a held close button"
            );
            view.scroll(&gfx, true)?;
            assert!(view.remove_window(&gfx, windows[0])?);
            assert_eq!(view.layout.screen, original_screen);
            assert_eq!(
                view.layout.per_page, per_page,
                "closing does not use the old popup as its monitor"
            );
            drop(view);
            assert!(
                !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
                "popup must release its HWND"
            );
        }
        Ok(())
    }

    #[test]
    fn multi_window_view_should_stay_on_screen_at_both_edges_and_high_dpi() {
        for scale in [1.0, 1.5, 2.0] {
            for left in [-1920, -960, -60] {
                let screen = RECT {
                    left: -1920,
                    top: -200,
                    right: 0,
                    bottom: 1080,
                };
                let anchor = RECT {
                    left,
                    top: 950,
                    right: left + 60,
                    bottom: 1020,
                };
                let layout = MultiWindowLayout::new(screen, anchor, DockEdge::Bottom, scale, 12);
                assert!(layout.bounds.left >= screen.left && layout.bounds.right <= screen.right);
                for rect in &layout.cards {
                    assert!(
                        rect.left >= 0 && rect.right <= layout.bounds.right - layout.bounds.left
                    );
                    assert!(
                        rect.top >= 0 && rect.bottom <= layout.bounds.bottom - layout.bounds.top
                    );
                }
            }
        }
    }

    #[test]
    fn beside_a_side_dock_the_previews_open_inward_and_keep_a_bridge() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        for (edge, anchor) in [
            (
                DockEdge::Left,
                RECT {
                    left: 14,
                    top: 480,
                    right: 74,
                    bottom: 540,
                },
            ),
            (
                DockEdge::Right,
                RECT {
                    left: 1846,
                    top: 480,
                    right: 1906,
                    bottom: 540,
                },
            ),
        ] {
            let layout = MultiWindowLayout::new(screen, anchor, edge, 1.25, 7);
            let bounds = layout.bounds;
            assert!(bounds.left >= screen.left && bounds.right <= screen.right);
            assert!(bounds.top >= screen.top && bounds.bottom <= screen.bottom);
            let gap_x = if edge == DockEdge::Left {
                assert!(bounds.left >= anchor.right);
                (anchor.right + bounds.left) / 2
            } else {
                assert!(bounds.right <= anchor.left);
                (bounds.right + anchor.left) / 2
            };
            assert!(layout.keeps_open(anchor, POINT { x: gap_x, y: 510 }));
            assert!(!layout.keeps_open(anchor, POINT { x: gap_x, y: 40 }));
        }
    }

    #[test]
    fn diagonal_paths_reach_each_preview_without_leaving_the_handoff_area() {
        for scale in [1.0, 1.25, 2.0] {
            for origin in [0, -1920] {
                let screen = RECT {
                    left: origin,
                    top: -200,
                    right: origin + 1920,
                    bottom: 1080,
                };
                for (edge, anchor) in [
                    (
                        DockEdge::Bottom,
                        RECT {
                            left: origin + 160,
                            top: 950,
                            right: origin + 240,
                            bottom: 1030,
                        },
                    ),
                    (
                        DockEdge::Left,
                        RECT {
                            left: origin + 14,
                            top: 480,
                            right: origin + 94,
                            bottom: 560,
                        },
                    ),
                    (
                        DockEdge::Right,
                        RECT {
                            left: origin + 1826,
                            top: 480,
                            right: origin + 1906,
                            bottom: 560,
                        },
                    ),
                ] {
                    let layout = MultiWindowLayout::new(screen, anchor, edge, scale, 3);
                    let b = layout.bounds;
                    for fraction in [0.1, 0.5, 0.9] {
                        let (source, target) = match edge {
                            DockEdge::Bottom => (
                                POINT {
                                    x: (anchor.left + anchor.right) / 2,
                                    y: anchor.top,
                                },
                                POINT {
                                    x: b.left + ((b.right - b.left) as f32 * fraction) as i32,
                                    y: b.bottom - 1,
                                },
                            ),
                            DockEdge::Left => (
                                POINT {
                                    x: anchor.right - 1,
                                    y: (anchor.top + anchor.bottom) / 2,
                                },
                                POINT {
                                    x: b.left + 1,
                                    y: b.top + ((b.bottom - b.top) as f32 * fraction) as i32,
                                },
                            ),
                            DockEdge::Right => (
                                POINT {
                                    x: anchor.left,
                                    y: (anchor.top + anchor.bottom) / 2,
                                },
                                POINT {
                                    x: b.right - 1,
                                    y: b.top + ((b.bottom - b.top) as f32 * fraction) as i32,
                                },
                            ),
                        };
                        for step in 0..=10 {
                            let t = step as f32 / 10.0;
                            let point = POINT {
                                x: (source.x as f32 + (target.x - source.x) as f32 * t).round()
                                    as i32,
                                y: (source.y as f32 + (target.y - source.y) as f32 * t).round()
                                    as i32,
                            };
                            assert!(
                                layout.keeps_open(anchor, point),
                                "edge={edge:?} scale={scale} target={fraction} step={step} point={point:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn pointer_should_cross_gap_from_icon_without_dismissing() {
        let anchor = RECT {
            left: 900,
            top: 950,
            right: 960,
            bottom: 1020,
        };
        let layout = MultiWindowLayout::new(
            RECT {
                left: 0,
                top: 0,
                right: 1920,
                bottom: 1080,
            },
            anchor,
            DockEdge::Bottom,
            1.0,
            2,
        );
        assert!(layout.keeps_open(
            anchor,
            POINT {
                x: 930,
                y: anchor.top - 5
            }
        ));
        assert!(!layout.keeps_open(
            anchor,
            POINT {
                x: 20,
                y: anchor.top - 5
            }
        ));
    }

    #[test]
    fn every_visible_card_should_have_a_distinct_click_target() {
        let layout = MultiWindowLayout::new(
            RECT {
                left: 0,
                top: 0,
                right: 1366,
                bottom: 768,
            },
            RECT {
                left: 600,
                top: 660,
                right: 660,
                bottom: 730,
            },
            DockEdge::Bottom,
            1.0,
            20,
        );
        for (index, rect) in layout.cards.iter().enumerate() {
            assert_eq!(
                layout.hit(POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2
                }),
                Some(index)
            );
        }
        assert!(layout.per_page < 20);
    }

    #[test]
    fn floating_media_layout_separates_pill_below_cards_and_hits_controls() {
        let screen = RECT {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 1080,
        };
        let anchor = RECT {
            left: 900,
            top: 980,
            right: 960,
            bottom: 1040,
        };
        let with_cards =
            MultiWindowLayout::with_media(screen, anchor, DockEdge::Bottom, 1.0, 2, true);
        let Some(cards_rect) = with_cards.cards_rect else {
            panic!("cards rect present");
        };
        let Some(media_rect) = with_cards.media_rect else {
            panic!("floating media rect present");
        };
        // Pill floats below the window preview cards with a clean transparent gap.
        assert!(
            media_rect.top > cards_rect.bottom,
            "media pill must float below cards, not attach"
        );
        assert_eq!(
            media_rect.bottom,
            with_cards.bounds.bottom - with_cards.bounds.top
        );
        assert!(with_cards.keeps_open(
            anchor,
            POINT {
                x: with_cards.bounds.left + (media_rect.left + media_rect.right) / 2,
                y: with_cards.bounds.top + cards_rect.bottom + 2,
            }
        ));
        for (idx, control) in [
            media::Control::Previous,
            media::Control::PlayPause,
            media::Control::Next,
        ]
        .into_iter()
        .enumerate()
        {
            let rect = with_cards.media_buttons[idx];
            assert_eq!(
                with_cards.hit_media_button(POINT {
                    x: (rect.left + rect.right) / 2,
                    y: (rect.top + rect.bottom) / 2,
                }),
                Some(control)
            );
        }

        // Minimized player with 0 windows still shows floating pill cleanly above the dock icon.
        let solo = MultiWindowLayout::with_media(screen, anchor, DockEdge::Bottom, 1.0, 0, true);
        assert!(solo.cards_rect.is_none());
        let Some(solo_media) = solo.media_rect else {
            panic!("solo media pill present");
        };
        assert!(solo_media.right > solo_media.left && solo_media.bottom > solo_media.top);

        // Single preview aligns flush in width with the compact media capsule below.
        let one_win = MultiWindowLayout::with_media(screen, anchor, DockEdge::Bottom, 1.0, 1, true);
        let Some(one_cards) = one_win.cards_rect else {
            panic!("single card rect present");
        };
        let Some(one_media) = one_win.media_rect else {
            panic!("single media rect present");
        };
        assert_eq!(
            one_media.right - one_media.left,
            one_cards.right - one_cards.left
        );
        assert_eq!(one_media.bottom - one_media.top, 48);
    }
}
