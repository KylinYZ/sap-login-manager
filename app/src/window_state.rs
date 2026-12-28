//! 冷启动居中，完全模式尺寸与精简模式自适应尺寸分开处理。
use gpui_kit::{px, size, App, Bounds, Global, Pixels, Size, Window};
use sap_backend::models::ViewMode;

const MIN_WIDTH: f32 = 430.;
const MIN_HEIGHT: f32 = 310.;
const DEFAULT_WIDTH: f32 = 880.;
const DEFAULT_HEIGHT: f32 = 600.;
const COMPACT_WIDTH: f32 = 460.;
const COMPACT_ROW_PITCH: f32 = 82.;
const COMPACT_CHROME_HEIGHT: f32 = 104.;
const COMPACT_MARGIN: f32 = 24.;
const PANEL_WIDTH: f32 = 760.;
const PANEL_HEIGHT: f32 = 600.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WindowLayout {
    Locked,
    Full,
    Compact { visible: usize },
    Panel,
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
struct Geometry {
    x: f32,
    y: f32,
    w: Option<f32>,
    h: Option<f32>,
}

impl Geometry {
    fn from_bounds(bounds: Bounds<Pixels>) -> Self {
        Self {
            x: bounds.origin.x.as_f32(),
            y: bounds.origin.y.as_f32(),
            w: Some(bounds.size.width.as_f32()),
            h: Some(bounds.size.height.as_f32()),
        }
    }

    fn dimensions(self) -> Option<Size<Pixels>> {
        let (width, height) = (self.w?, self.h?);
        (width.is_finite() && width > 0. && height.is_finite() && height > 0.)
            .then(|| size(px(width), px(height)))
    }
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
struct WindowStateData {
    #[serde(flatten)]
    last: Option<Geometry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    full: Option<Geometry>,
    #[serde(default)]
    stable_size: bool,
}

impl WindowStateData {
    fn restored_full(&self) -> Option<Geometry> {
        // 新版直接记录完全模式。兼容旧版仅保存一套坐标与宽高的文件。
        self.full
            .filter(|geometry| geometry.dimensions().is_some())
            .or_else(|| {
                self.last.filter(|geometry| {
                    geometry.dimensions().is_some_and(|dimensions| {
                        self.stable_size || is_usable_legacy_size(dimensions)
                    })
                })
            })
    }
}

fn is_usable_legacy_size(dimensions: Size<Pixels>) -> bool {
    if dimensions.width < px(MIN_WIDTH) || dimensions.height < px(MIN_HEIGHT) {
        return false;
    }
    let compact_width = (dimensions.width.as_f32() - COMPACT_WIDTH).abs() <= 2.;
    let compact_height = [348., 424.]
        .iter()
        .any(|height| (dimensions.height.as_f32() - height).abs() <= 2.);
    !(compact_width && compact_height)
}

#[derive(Default)]
struct WindowSession {
    layout: Option<WindowLayout>,
    full: Option<Geometry>,
    center_workspace_on_startup: bool,
}

impl Global for WindowSession {}

fn state_path() -> std::path::PathBuf {
    crate::data_dir().join("window-state.json")
}

pub(crate) fn minimum_size(available: Size<Pixels>) -> Size<Pixels> {
    size(
        px(MIN_WIDTH).min(available.width),
        px(MIN_HEIGHT).min(available.height),
    )
}

fn default_size() -> Size<Pixels> {
    size(px(DEFAULT_WIDTH), px(DEFAULT_HEIGHT))
}

fn compact_size(visible: usize, usable: Size<Pixels>) -> Size<Pixels> {
    let requested_height = if visible == 0 {
        360.
    } else {
        COMPACT_CHROME_HEIGHT + COMPACT_ROW_PITCH * visible as f32
    };
    size(
        px(COMPACT_WIDTH).min(usable.width),
        px(requested_height.max(MIN_HEIGHT)).min(usable.height),
    )
}

pub(crate) fn startup_bounds(cx: &mut App) -> Bounds<Pixels> {
    let stored: WindowStateData = std::fs::read(state_path())
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    let full = stored.restored_full();
    let mode = crate::state::AppState::global(cx)
        .store
        .lock()
        .settings
        .view_mode;
    let desired_size = match mode {
        ViewMode::Full => full
            .and_then(Geometry::dimensions)
            .unwrap_or_else(default_size),
        ViewMode::Simple => size(px(COMPACT_WIDTH), px(440.)),
    };
    let bounds = if let Some(display) = cx.primary_display() {
        centered_in_work_area(desired_size, display.visible_bounds())
    } else {
        Bounds::centered(None, desired_size, cx)
    };
    // 始终保存一个完全模式基线，关在小窗口中也不会把精简尺寸当成下次的完全模式尺寸。
    cx.set_global(WindowSession {
        layout: Some(WindowLayout::Locked),
        center_workspace_on_startup: true,
        full: full.or_else(|| {
            Some(Geometry::from_bounds(Bounds {
                origin: bounds.origin,
                size: default_size(),
            }))
        }),
    });
    bounds
}

fn inset_work_area(mut area: Bounds<Pixels>) -> Bounds<Pixels> {
    let margin = px(COMPACT_MARGIN);
    let horizontal = ((area.size.width - px(MIN_WIDTH)) / 2.).clamp(px(0.), margin);
    let vertical = ((area.size.height - px(MIN_HEIGHT)) / 2.).clamp(px(0.), margin);
    area.origin.x += horizontal;
    area.origin.y += vertical;
    area.size.width -= horizontal * 2.;
    area.size.height -= vertical * 2.;
    area
}

fn fit_to_work_area(mut bounds: Bounds<Pixels>, work_area: Bounds<Pixels>) -> Bounds<Pixels> {
    let minimum = minimum_size(work_area.size);
    bounds.size.width = bounds.size.width.clamp(minimum.width, work_area.size.width);
    bounds.size.height = bounds
        .size
        .height
        .clamp(minimum.height, work_area.size.height);
    let max_x =
        (work_area.origin.x + work_area.size.width - bounds.size.width).max(work_area.origin.x);
    let max_y =
        (work_area.origin.y + work_area.size.height - bounds.size.height).max(work_area.origin.y);
    bounds.origin.x = bounds.origin.x.clamp(work_area.origin.x, max_x);
    bounds.origin.y = bounds.origin.y.clamp(work_area.origin.y, max_y);
    bounds
}

fn centered_in_work_area(dimensions: Size<Pixels>, work_area: Bounds<Pixels>) -> Bounds<Pixels> {
    let mut bounds = fit_to_work_area(
        Bounds {
            origin: work_area.origin,
            size: dimensions,
        },
        work_area,
    );
    bounds.origin.x = work_area.origin.x + (work_area.size.width - bounds.size.width) / 2.;
    bounds.origin.y = work_area.origin.y + (work_area.size.height - bounds.size.height) / 2.;
    bounds
}

pub(crate) fn update_layout(layout: WindowLayout, window: &mut Window, cx: &mut App) {
    let session = cx.default_global::<WindowSession>();
    if session.layout == Some(layout) {
        return;
    }
    if session.layout == Some(WindowLayout::Full) {
        session.full = Some(Geometry::from_bounds(window.window_bounds().get_bounds()));
    }
    session.layout = Some(layout);
    let full_size = session
        .full
        .and_then(Geometry::dimensions)
        .unwrap_or_else(default_size);
    let center = matches!(layout, WindowLayout::Full | WindowLayout::Compact { .. })
        && std::mem::take(&mut session.center_workspace_on_startup);
    let current = window.bounds();
    let work_area = window
        .display(cx)
        .or_else(|| cx.primary_display())
        .map(|display| display.visible_bounds());
    let usable = work_area.map(inset_work_area);
    let area_size = work_area
        .map(|bounds| bounds.size)
        .unwrap_or(size(px(DEFAULT_WIDTH), px(720.)));
    let desired = match layout {
        WindowLayout::Locked => size(
            current.size.width.max(px(COMPACT_WIDTH)),
            current.size.height.max(px(440.)),
        ),
        WindowLayout::Full => full_size,
        WindowLayout::Compact { visible } => {
            compact_size(visible, usable.map(|area| area.size).unwrap_or(area_size))
        }
        WindowLayout::Panel => size(
            current.size.width.max(px(PANEL_WIDTH)),
            current.size.height.max(px(PANEL_HEIGHT)),
        ),
    };
    let area = if matches!(layout, WindowLayout::Compact { .. }) {
        usable
    } else {
        work_area
    };
    let next = Bounds {
        origin: current.origin,
        size: desired,
    };
    let next = area.map_or(next, |area| {
        if center {
            centered_in_work_area(desired, area)
        } else {
            fit_to_work_area(next, area)
        }
    });
    let compact = matches!(layout, WindowLayout::Compact { .. });
    if window.is_fullscreen()
        || (window.is_maximized() && !compact)
        || (current == next && !window.is_maximized())
    {
        return;
    }
    window.defer(cx, move |window, cx| {
        if cx.global::<WindowSession>().layout == Some(layout) {
            apply_bounds(window, cx, next, compact);
        }
    });
}

#[cfg(windows)]
fn apply_bounds(window: &mut Window, cx: &mut App, bounds: Bounds<Pixels>, compact: bool) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetClientRect, GetWindowRect, SetWindowPos, ShowWindow, SWP_NOACTIVATE, SWP_NOZORDER,
        SW_RESTORE,
    };

    let hwnd = HasWindowHandle::window_handle(window)
        .ok()
        .and_then(|handle| match handle.as_raw() {
            RawWindowHandle::Win32(handle) => Some(handle.hwnd.get()),
            _ => None,
        });
    let Some(hwnd) = hwnd else {
        window.resize(bounds.size);
        return;
    };
    let expected = cx.global::<WindowSession>().layout;
    window
        .spawn(cx, async move |cx| {
            // 与 GPUI Windows resize 一致，从事件队列更新 HWND，让窗口消息在绘制外回调。
            let Ok(Some((scale, restore))) = cx.update(|window, cx| {
                (cx.global::<WindowSession>().layout == expected)
                    .then(|| (window.scale_factor(), compact && window.is_maximized()))
            }) else {
                return;
            };
            let to_device = |value: Pixels| (value.as_f32() * scale).round() as i32;
            // SAFETY: HWND 来源于仍存活的 GPUI 窗口。Get*Rect 填充栈上的 RECT，位置更新不抢焦点或改变层级。
            unsafe {
                let hwnd = hwnd as _;
                if restore {
                    ShowWindow(hwnd, SW_RESTORE);
                }
                let mut outer = RECT::default();
                let mut client = RECT::default();
                if GetWindowRect(hwnd, &mut outer) == 0 || GetClientRect(hwnd, &mut client) == 0 {
                    return;
                }
                let frame_width = (outer.right - outer.left) - (client.right - client.left);
                let frame_height = (outer.bottom - outer.top) - (client.bottom - client.top);
                SetWindowPos(
                    hwnd,
                    std::ptr::null_mut(),
                    to_device(bounds.origin.x) - frame_width / 2,
                    to_device(bounds.origin.y) - frame_height / 2,
                    to_device(bounds.size.width) + frame_width,
                    to_device(bounds.size.height) + frame_height,
                    SWP_NOACTIVATE | SWP_NOZORDER,
                );
            }
        })
        .detach();
}

#[cfg(not(windows))]
fn apply_bounds(window: &mut Window, _: &mut App, bounds: Bounds<Pixels>, _: bool) {
    window.resize(bounds.size);
}

pub(crate) fn persist_current_bounds(window: &Window, cx: &mut App) {
    let latest = Geometry::from_bounds(window.window_bounds().get_bounds());
    let session = cx.default_global::<WindowSession>();
    if session.layout == Some(WindowLayout::Full) {
        session.full = Some(latest);
    }
    let stored = WindowStateData {
        last: Some(latest),
        full: session.full,
        stable_size: true,
    };
    let Ok(bytes) = serde_json::to_vec(&stored) else {
        return;
    };
    let path = state_path();
    let tmp = path.with_extension("json.tmp");
    if let Err(error) = std::fs::write(&tmp, bytes).and_then(|()| std::fs::rename(&tmp, path)) {
        log::warn!("无法保存窗口位置和尺寸：{error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::point;

    #[test]
    fn cold_start_centers_in_shifted_primary_work_area() {
        let area = Bounds {
            origin: point(px(100.), px(60.)),
            size: size(px(1280.), px(688.)),
        };
        let centered = centered_in_work_area(default_size(), area);
        assert_eq!(centered.origin, point(px(300.), px(104.)));
        assert_eq!(centered_in_work_area(size(px(1500.), px(900.)), area), area);
    }

    #[test]
    fn compact_grows_to_six_complete_rows_at_1080p_150_percent() {
        let area = Bounds {
            origin: point(px(0.), px(0.)),
            size: size(px(1280.), px(688.)),
        };
        let usable = inset_work_area(area);
        assert_eq!(compact_size(1, usable.size), size(px(460.), px(310.)));
        assert_eq!(compact_size(4, usable.size), size(px(460.), px(432.)));
        let crowded = compact_size(50, usable.size);
        assert_eq!(crowded.height, px(640.));
        assert!(crowded.height >= px(COMPACT_CHROME_HEIGHT + 6. * COMPACT_ROW_PITCH));
        assert!(crowded.height < px(COMPACT_CHROME_HEIGHT + 7. * COMPACT_ROW_PITCH));
    }

    #[test]
    fn compact_and_panel_dimensions_do_not_replace_full_manual_size() {
        let saved: WindowStateData = serde_json::from_str(r#"{"x":10,"y":20,"w":460,"h":640,"stable_size":true,"full":{"x":10,"y":20,"w":1010,"h":710}}"#).unwrap();
        assert_eq!(
            saved.restored_full().and_then(Geometry::dimensions),
            Some(size(px(1010.), px(710.)))
        );
        let legacy: WindowStateData =
            serde_json::from_str(r#"{"x":12,"y":24,"w":745,"h":680}"#).unwrap();
        assert_eq!(
            legacy.restored_full().and_then(Geometry::dimensions),
            Some(size(px(745.), px(680.)))
        );
    }
}
