//! An explicitly opened, event-driven weather panel. No worker or timer here.
#[path = "popup/data.rs"]
pub mod data;
#[path = "popup/layout.rs"]
mod layout;
#[path = "popup/text.rs"]
pub mod text;
#[path = "popup/view.rs"]
mod view;

use crate::{
    appearance::Look,
    cursor::{handle_set_cursor, set_zones},
    gfx::Gfx,
    scene::Theme,
};
use anyhow::Result;
use data::{Data, Selection};
use layout::{Hit, Layout};
use muelle_config::Language;
use muelle_core::frame::DockEdge;
use muelle_shell::system::animations_enabled;
use std::{cell::Cell, sync::OnceLock};
use windows::{
    Foundation::TimeSpan,
    UI::Composition::Desktop::DesktopWindowTarget,
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        System::{LibraryLoader::GetModuleHandleW, WinRT::Composition::ICompositorDesktopInterop},
        UI::{
            Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture, SetFocus},
            WindowsAndMessaging::*,
        },
    },
    core::{Interface, h, w},
};
use windows_numerics::{Vector2, Vector3};

pub const CLOSE: isize = -1;
const NEXT_DAY: isize = -2;
const PREVIOUS_DAY: isize = -3;
const NEXT_HOURS: isize = -4;
const PREVIOUS_HOURS: isize = -5;
const TODAY: isize = -6;
const CANCEL_PRESS: isize = -7;

thread_local! {
    static RELEASING_CAPTURE: Cell<bool> = const { Cell::new(false) };
}

fn release_self_capture() {
    RELEASING_CAPTURE.with(|flag| flag.set(true));
    // SAFETY: Paired on UI thread to prevent `WM_CAPTURECHANGED` from dismissing clicks inside Weather.
    unsafe {
        let _ = ReleaseCapture();
    }
    RELEASING_CAPTURE.with(|flag| flag.set(false));
}

pub enum Action {
    Close,
    Select(Selection),
    ToggleUnit,
    OpenSettings,
}

#[derive(Clone, Copy, PartialEq)]
pub struct Context {
    pub anchor: RECT,
    pub screen: RECT,
    pub edge: DockEdge,
    pub scale: f32,
    pub look: Look,
    pub language: Language,
    pub temperature_unit: muelle_config::WeatherTemperatureUnit,
    pub revision: u64,
    pub hour: i64,
    pub has_data: bool,
}

impl Context {
    fn same_surface(self, other: Self) -> bool {
        self.screen == other.screen
            && self.scale == other.scale
            && self.look == other.look
            && self.language == other.language
            && self.temperature_unit == other.temperature_unit
            && self.revision == other.revision
            && self.hour == other.hour
            && self.has_data == other.has_data
    }
}

pub struct Popup {
    hwnd: HWND,
    target: DesktopWindowTarget,
    context: Context,
    layout: Layout,
    view: view::View,
    previous: HWND,
    selection: Selection,
    days: Vec<i64>,
    hours: Vec<Option<i64>>,
    previous_hours: bool,
    next_hours: bool,
    pressed: Option<Hit>,
}

impl Popup {
    /// Construct hidden. Focus/capture are acquired only for a user's explicit click.
    pub fn new(gfx: &Gfx, context: Context, data: &Data) -> Result<Self> {
        let layout = Layout::new(
            context.anchor,
            context.screen,
            context.edge,
            context.scale,
            context.has_data,
        )
        .ok_or_else(|| anyhow::anyhow!("weather popup cannot fit monitor"))?;
        let view = view::build(gfx, context, layout, data)?;
        let hwnd = create(layout.bounds)?;
        let target = unsafe {
            gfx.compositor
                .cast::<ICompositorDesktopInterop>()?
                .CreateDesktopWindowTarget(hwnd, true)
        };
        let target = match target {
            Ok(target) => target,
            Err(e) => {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return Err(e.into());
            }
        };
        let popup = Self {
            hwnd,
            target,
            context,
            layout,
            view,
            previous: HWND::default(),
            selection: data.selection,
            days: data.days.iter().map(|d| d.time).collect(),
            hours: data.hours.iter().map(|h| h.time).collect(),
            previous_hours: data.previous_hours,
            next_hours: data.next_hours,
            pressed: None,
        };
        popup.target.SetRoot(&popup.view.root)?;
        popup.sync_cursor_zones();
        popup.caption(data)?;
        Ok(popup)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    fn sync_cursor_zones(&self) {
        let zones = self.layout.interactive_zones_for(
            self.context.has_data,
            self.previous_hours,
            self.next_hours,
            self.hours.len(),
            self.days.len(),
        );
        set_zones(self.hwnd, zones);
    }

    pub fn show(&mut self) -> bool {
        unsafe {
            self.previous = GetForegroundWindow();
            let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            let _ = SetForegroundWindow(self.hwnd);
            if GetForegroundWindow() != self.hwnd {
                return false;
            }
            let _ = SetFocus(Some(self.hwnd));
        }
        crate::cursor::refresh(self.hwnd);
        if animations_enabled() {
            let _ = self.animate_open();
        }
        true
    }

    fn animate_open(&self) -> Result<()> {
        let c = self.view.root.Compositor()?;
        let s = self.layout.scale;
        let w = self.layout.width * s;
        let h = self.layout.height * s;
        let (cx, cy, dx, dy) = match self.context.edge {
            DockEdge::Bottom => (w * 0.5, h, 0.0, 14.0 * s),
            DockEdge::Left => (0.0, h * 0.5, -14.0 * s, 0.0),
            DockEdge::Right => (w, h * 0.5, 14.0 * s, 0.0),
        };
        self.view.root.SetCenterPoint(Vector3::new(cx, cy, 0.0))?;
        let spring =
            c.CreateCubicBezierEasingFunction(Vector2::new(0.18, 0.96), Vector2::new(0.26, 1.03))?;
        let ease =
            c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0))?;
        let dur = TimeSpan {
            Duration: 210 * 10_000,
        };
        let fade_dur = TimeSpan {
            Duration: 140 * 10_000,
        };

        let scale = c.CreateVector3KeyFrameAnimation()?;
        scale.SetDuration(dur)?;
        scale.InsertKeyFrame(0.0, Vector3::new(0.90, 0.90, 1.0))?;
        scale.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(1.0, 1.0, 1.0), &spring)?;

        let offset = c.CreateVector3KeyFrameAnimation()?;
        offset.SetDuration(dur)?;
        offset.InsertKeyFrame(0.0, Vector3::new(dx, dy, 0.0))?;
        offset.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(0.0, 0.0, 0.0), &ease)?;

        let fade = c.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(fade_dur)?;
        fade.InsertKeyFrame(0.0, 0.0)?;
        fade.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease)?;

        self.view.root.StartAnimation(h!("Scale"), &scale)?;
        self.view.root.StartAnimation(h!("Offset"), &offset)?;
        self.view.root.StartAnimation(h!("Opacity"), &fade)?;
        Ok(())
    }

    fn animate_content_transition(&self) -> Result<()> {
        let c = self.view.content.Compositor()?;
        let ease =
            c.CreateCubicBezierEasingFunction(Vector2::new(0.16, 1.0), Vector2::new(0.3, 1.0))?;
        let dur = TimeSpan {
            Duration: 165 * 10_000,
        };
        let offset = c.CreateVector3KeyFrameAnimation()?;
        offset.SetDuration(dur)?;
        offset.InsertKeyFrame(0.0, Vector3::new(0.0, 8.0 * self.layout.scale, 0.0))?;
        offset.InsertKeyFrameWithEasingFunction(1.0, Vector3::new(0.0, 0.0, 0.0), &ease)?;

        let fade = c.CreateScalarKeyFrameAnimation()?;
        fade.SetDuration(dur)?;
        fade.InsertKeyFrame(0.0, 0.25)?;
        fade.InsertKeyFrameWithEasingFunction(1.0, 1.0, &ease)?;

        self.view.content.StartAnimation(h!("Offset"), &offset)?;
        self.view.content.StartAnimation(h!("Opacity"), &fade)?;
        Ok(())
    }

    pub fn needs_data(&self, context: Context) -> bool {
        !self.context.same_surface(context)
    }

    pub fn same_display(&self, context: Context) -> bool {
        self.context.screen == context.screen && self.context.edge == context.edge
    }

    pub fn update(&mut self, gfx: &Gfx, context: Context, data: Option<&Data>) -> Result<()> {
        let layout = Layout::new(
            context.anchor,
            context.screen,
            context.edge,
            context.scale,
            context.has_data,
        )
        .ok_or_else(|| anyhow::anyhow!("weather popup cannot fit monitor"))?;
        let same_size = self.layout.width == layout.width
            && self.layout.height == layout.height
            && self.layout.scale == layout.scale
            && self.context.look == context.look;
        if let Some(data) = data {
            self.context = context;
            if same_size {
                let theme = Theme::for_popup_look(context.look);
                let next_content = view::build_content(gfx, context, layout, data, theme.light)?;
                let children = self.view.root.Children()?;
                children.Remove(&self.view.content)?;
                crate::weather::close_tree(&self.view.content);
                children.InsertAtTop(&next_content)?;
                self.view.content = next_content;
                if animations_enabled() {
                    let _ = self.animate_content_transition();
                }
            } else {
                let view = view::build(gfx, context, layout, data)?;
                self.target.SetRoot(&view.root)?;
                self.view = view;
            }
            self.caption(data)?;
            self.selection = data.selection;
            self.days = data.days.iter().map(|d| d.time).collect();
            self.hours = data.hours.iter().map(|h| h.time).collect();
            self.previous_hours = data.previous_hours;
            self.next_hours = data.next_hours;
            self.pressed = None;
        }
        if self.layout.bounds != layout.bounds {
            let r = layout.bounds;
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOACTIVATE,
                )?;
            }
        }
        self.context = context;
        self.layout = layout;
        self.sync_cursor_zones();
        Ok(())
    }

    fn caption(&self, data: &Data) -> Result<()> {
        unsafe {
            SetWindowTextW(
                self.hwnd,
                &windows::core::HSTRING::from(format!(
                    "{} · {} · {} · {}",
                    data.title, data.location, data.condition, data.degrees
                )),
            )?;
        }
        Ok(())
    }

    pub fn selection(&self) -> Selection {
        self.selection
    }

    pub fn action(&mut self, event: isize) -> Option<Action> {
        if event == CLOSE {
            return Some(Action::Close);
        }
        if event == CANCEL_PRESS {
            self.pressed = None;
            return None;
        }
        let hit = match event {
            NEXT_DAY | PREVIOUS_DAY => {
                if !self.context.has_data {
                    return None;
                }
                let current = self
                    .days
                    .iter()
                    .position(|t| Some(*t) == self.selection.day);
                let next = if event == NEXT_DAY {
                    current.map_or(0, |i| (i + 1).min(self.days.len().saturating_sub(1)))
                } else {
                    current.unwrap_or(0).saturating_sub(1)
                };
                Some(Hit::Day(next))
            }
            NEXT_HOURS => self.context.has_data.then_some(Hit::NextHours),
            PREVIOUS_HOURS => self.context.has_data.then_some(Hit::PreviousHours),
            TODAY => self.context.has_data.then_some(Hit::Day(0)),
            down if down <= -16 => {
                self.pressed = self.layout.hit(unpack(-16 - down), self.context.has_data);
                return None;
            }
            click if click >= 0 => {
                let hit = self.layout.hit(unpack(click), self.context.has_data);
                let pressed = self.pressed.take();
                hit.filter(|h| Some(*h) == pressed)
            }
            _ => None,
        }?;
        match hit {
            Hit::ToggleUnit => Some(Action::ToggleUnit),
            Hit::OpenSettings => Some(Action::OpenSettings),
            Hit::Day(index) => {
                let next = Selection {
                    day: Some(*self.days.get(index)?),
                    page: 0,
                    hour: None,
                };
                (next != self.selection).then_some(Action::Select(next))
            }
            Hit::Hour(index) => {
                let next = Selection {
                    hour: *self.hours.get(index)?,
                    ..self.selection
                };
                (next != self.selection).then_some(Action::Select(next))
            }
            Hit::PreviousHours if self.previous_hours => {
                let next = Selection {
                    page: self.selection.page.saturating_sub(1),
                    hour: None,
                    ..self.selection
                };
                (next != self.selection).then_some(Action::Select(next))
            }
            Hit::NextHours if self.next_hours => {
                let next = Selection {
                    page: self.selection.page + 1,
                    hour: None,
                    ..self.selection
                };
                (next != self.selection).then_some(Action::Select(next))
            }
            _ => None,
        }
    }

    pub fn refresh_backdrops(&self, gfx: &Gfx) -> Result<()> {
        gfx.refresh_backdrops(&self.view.root)?;
        Ok(())
    }
}

impl Drop for Popup {
    fn drop(&mut self) {
        set_zones(self.hwnd, Vec::new());
        // Disconnect this window's Composition target explicitly.
        let _ = self
            .target
            .SetRoot(None::<&windows::UI::Composition::Visual>);
        let _ = self.target.Close();
        unsafe {
            if GetCapture() == self.hwnd {
                release_self_capture();
            }
            // Escape restores the previous app; an external focus change wins.
            if GetForegroundWindow() == self.hwnd {
                let previous = if IsWindow(Some(self.previous)).as_bool()
                    && IsWindowVisible(self.previous).as_bool()
                    && !IsIconic(self.previous).as_bool()
                {
                    self.previous
                } else {
                    GetShellWindow()
                };
                let _ = SetForegroundWindow(previous);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn create(bounds: RECT) -> Result<HWND> {
    static CLASS: OnceLock<()> = OnceLock::new();
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = w!("MuelleWeatherPopup");
        CLASS.get_or_init(|| {
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: class,
                ..Default::default()
            });
        });
        let hwnd = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            class,
            w!("Weather"),
            WS_POPUP,
            bounds.left,
            bounds.top,
            bounds.right - bounds.left,
            bounds.bottom - bounds.top,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        crate::menu::apply_popup_frame(hwnd);
        Ok(hwnd)
    }
}

fn unpack(value: isize) -> POINT {
    POINT {
        x: (value as u32 & 0xffff) as i16 as i32,
        y: ((value as u32 >> 16) & 0xffff) as i16 as i32,
    }
}

fn post(hwnd: HWND, action: isize) {
    crate::app::weather_popup_signal(hwnd, action);
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    let point = POINT {
        x: (l.0 as u32 & 0xffff) as i16 as i32,
        y: ((l.0 as u32 >> 16) & 0xffff) as i16 as i32,
    };
    match msg {
        WM_CLOSE => {
            post(hwnd, CLOSE);
            return LRESULT(0);
        }
        WM_ACTIVATE if w.0 & 0xffff == WA_INACTIVE as usize => post(hwnd, CLOSE),
        WM_CAPTURECHANGED => {
            if l.0 != hwnd.0 as isize && !RELEASING_CAPTURE.with(Cell::get) {
                post(hwnd, CANCEL_PRESS);
            }
            return LRESULT(0);
        }
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN | WM_XBUTTONDOWN => {
            let mut rect = RECT::default();
            unsafe {
                let _ = GetClientRect(hwnd, &mut rect);
            }
            if point.x < 0 || point.y < 0 || point.x >= rect.right || point.y >= rect.bottom {
                post(hwnd, CLOSE);
            } else if msg == WM_LBUTTONDOWN {
                unsafe {
                    SetCapture(hwnd);
                }
                post(hwnd, -16 - l.0 as u32 as isize);
            }
            return LRESULT(0);
        }
        WM_LBUTTONUP => {
            if unsafe { GetCapture() == hwnd } {
                release_self_capture();
            }
            if point.x >= 0 && point.y >= 0 {
                post(hwnd, l.0 as u32 as isize);
            }
            return LRESULT(0);
        }
        WM_MOUSEMOVE => {
            crate::cursor::refresh(hwnd);
            return LRESULT(0);
        }
        WM_KEYDOWN => {
            let action = match w.0 {
                0x1b => Some(CLOSE),
                0x28 => Some(NEXT_DAY),
                0x26 => Some(PREVIOUS_DAY),
                0x27 => Some(NEXT_HOURS),
                0x25 => Some(PREVIOUS_HOURS),
                0x24 => Some(TODAY),
                _ => None,
            };
            if let Some(action) = action {
                post(hwnd, action);
            }
            return LRESULT(0);
        }
        WM_CHAR => return LRESULT(0),
        WM_SETCURSOR => {
            if let Some(res) = handle_set_cursor(hwnd, l) {
                return res;
            }
        }
        _ => {}
    }
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appearance::Material;
    use windows::{
        UI::Composition::{CompositionBackdropBrush, ContainerVisual, SpriteVisual},
        Win32::System::WinRT::{
            CreateDispatcherQueueController, DQTAT_COM_STA, DQTYPE_THREAD_CURRENT,
            DispatcherQueueOptions,
        },
    };

    fn backdrops(root: &ContainerVisual) -> Result<usize> {
        let mut count = 0;
        if let Ok(sprite) = root.cast::<SpriteVisual>()
            && let Ok(brush) = sprite.Brush()
            && brush.cast::<CompositionBackdropBrush>().is_ok()
        {
            count += 1;
        }
        for visual in root.Children()? {
            if let Ok(child) = visual.cast::<ContainerVisual>() {
                count += backdrops(&child)?;
            }
        }
        Ok(count)
    }

    #[test]
    #[ignore = "Hidden owned popup only: no focus, capture, location, network or live Dock changes"]
    fn native_forecast_panel_retains_on_moves_tracks_material_and_releases_resources() -> Result<()>
    {
        let _queue = unsafe {
            CreateDispatcherQueueController(DispatcherQueueOptions {
                dwSize: size_of::<DispatcherQueueOptions>() as u32,
                threadType: DQTYPE_THREAD_CURRENT,
                apartmentType: DQTAT_COM_STA,
            })?
        };
        let gfx = Gfx::new()?;
        let mut forecast = muelle_weather::decode(include_bytes!(
            "../../../../crates/muelle-weather/tests/forecast.json"
        ))?;
        let start = forecast.days[0].time;
        forecast.hours = (1..120)
            .map(|i| muelle_weather::Hour {
                time: forecast.current.time + i * 3600,
                temperature_c: 15.0 + (i % 7) as f32,
                feels_like_c: Some(14.0),
                wind_kmh: Some(9.0),
                condition: muelle_weather::Condition::PartlyCloudy,
                precipitation_percent: Some(((i * 3) % 100) as u8),
                is_day: Some(i < 8),
            })
            .collect();
        forecast.days = (0..5)
            .map(|i| muelle_weather::Day {
                time: start + i * 86400,
                low_c: 10.0 + i as f32,
                high_c: 19.0 + i as f32,
                condition: muelle_weather::Condition::PartlyCloudy,
                wind_max_kmh: Some(18.0),
                precipitation_percent: Some(30),
                sunrise: Some(start + i * 86400 + 6 * 3600),
                sunset: Some(start + i * 86400 + 18 * 3600),
            })
            .collect();
        let data = Data::new(
            Some(&forecast),
            Language::Es,
            forecast.current.time,
            data::Status {
                has_location: true,
                ..Default::default()
            },
        );
        assert_eq!(data.hours.len(), 6);
        assert_eq!(data.days.len(), 5);
        for material in Material::ALL {
            for light in [false, true] {
                for glass in [false, true] {
                    for scale in [1.0, 1.5] {
                        let context = Context {
                            anchor: RECT {
                                left: -32000,
                                top: -31000,
                                right: -31780,
                                bottom: -30952,
                            },
                            screen: RECT {
                                left: -33000,
                                top: -33000,
                                right: -30000,
                                bottom: -30000,
                            },
                            edge: DockEdge::Bottom,
                            scale,
                            look: Look {
                                material,
                                light,
                                glass,
                            },
                            language: Language::Es,
                            temperature_unit: Default::default(),
                            revision: 1,
                            hour: 0,
                            has_data: true,
                        };
                        let mut popup = Popup::new(&gfx, context, &data)?;
                        let hwnd = popup.hwnd();
                        assert_eq!(backdrops(&popup.view.root)?, usize::from(glass));
                        assert_ne!(unsafe { GetForegroundWindow() }, hwnd);
                        assert_ne!(unsafe { GetCapture() }, hwnd);
                        assert!(popup.action(9999).is_none());
                        assert!(popup.action(0).is_none());
                        assert!(matches!(
                            popup.action(NEXT_DAY),
                            Some(Action::Select(Selection {
                                day: Some(_),
                                page: 0,
                                hour: None
                            }))
                        ));
                        assert!(popup.action(PREVIOUS_DAY).is_none());
                        let click = (((383.0 * popup.layout.scale) as u32) << 16)
                            | (40.0 * popup.layout.scale) as u32;
                        assert!(
                            popup.action(click as isize).is_none(),
                            "a release alone cannot select a day"
                        );
                        popup.action(-16 - click as isize);
                        assert!(matches!(
                            popup.action(click as isize),
                            Some(Action::Select(Selection {
                                day: Some(_),
                                page: 0,
                                hour: None
                            }))
                        ));
                        popup.update(&gfx, context, Some(&data))?;
                        assert!(popup.action(PREVIOUS_DAY).is_some());
                        drop(popup);
                        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
                    }
                }
            }
        }
        Ok(())
    }
}
