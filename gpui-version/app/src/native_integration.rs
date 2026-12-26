//! Windows 原生集成：系统托盘 + 全局热键
//!
//! - 托盘图标：左键/「显示主窗口」激活窗口；「退出」结束进程
//! - 全局热键（默认 Ctrl+Shift+S）：打开快速登录窗口
//! - 原生回调只投递事件，GPUI 主线程按需更新窗口。
//!
//! 托盘使用内嵌应用图标，运行时从数据目录加载。

use std::sync::OnceLock;

use async_channel::{Receiver, Sender};
use global_hotkey::{
    hotkey::{HotKey, Modifiers},
    GlobalHotKeyEvent, GlobalHotKeyManager, HotKeyState,
};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{
    MouseButton as TrayMouseButton, MouseButtonState as TrayMouseButtonState, TrayIcon,
    TrayIconBuilder, TrayIconEvent,
};

use gpui_kit::*;

use crate::state::AppState;
use crate::ui::i18n::{t, tf};
use crate::ui::main_page::MainPage;
use crate::ui::SapApp;
use sap_backend::commands::settings as settings_cmd;

/// 内嵌应用图标（多尺寸 ico，托盘自动选用；与 build.rs 资源嵌入同源）
const ICON_BYTES: &[u8] = include_bytes!("../icons/login-manager-v2.ico");

enum NativeEvent {
    Show,
    Quit,
    Hotkey(u32),
    Minimized,
}

static NATIVE_EVENTS: OnceLock<Sender<NativeEvent>> = OnceLock::new();

fn send_event(event: NativeEvent) {
    if let Some(sender) = NATIVE_EVENTS.get() {
        // 回调可在原生消息分发期间执行，只排队。关闭接收端后丢弃迟到的通知。
        let _ = sender.try_send(event);
    }
}

fn install_event_handlers() -> Result<Receiver<NativeEvent>, String> {
    let (sender, receiver) = async_channel::unbounded();
    NATIVE_EVENTS
        .set(sender)
        .map_err(|_| "Native event handlers already installed".to_string())?;
    // 这些 crate 的回调只能设置一次，要在创建托盘及注册热键前安装。
    TrayIconEvent::set_event_handler(Some(|event| {
        if matches!(
            event,
            TrayIconEvent::Click {
                button: TrayMouseButton::Left,
                button_state: TrayMouseButtonState::Up,
                ..
            }
        ) {
            send_event(NativeEvent::Show);
        }
    }));
    GlobalHotKeyEvent::set_event_handler(Some(|event: GlobalHotKeyEvent| {
        if event.state == HotKeyState::Pressed {
            send_event(NativeEvent::Hotkey(event.id));
        }
    }));
    MenuEvent::set_event_handler(Some(|event: MenuEvent| match event.id.0.as_str() {
        "show" => send_event(NativeEvent::Show),
        "quit" => send_event(NativeEvent::Quit),
        _ => {}
    }));
    Ok(receiver)
}

/// Windows 原生集成句柄（存 AppState 持有即生效；进程退出时自动清理）
pub struct NativeIntegration {
    /// 托盘句柄必须持有：drop 时图标会从任务栏移除
    _tray: TrayIcon,
    wake_hotkey: Option<RegisteredHotkey>,
    events: Option<Receiver<NativeEvent>>,
}

impl NativeIntegration {
    pub fn new(shortcut: Option<&str>) -> Result<(Self, Option<String>), String> {
        let icon_path = ensure_icon_file()?;
        let icon = tray_icon::Icon::from_path(&icon_path, None).map_err(|e| e.to_string())?;
        let events = if cfg!(test) {
            None
        } else {
            Some(install_event_handlers()?)
        };

        let menu = build_menu();
        // 托盘是关闭到托盘 / 退出的唯一入口，必须优先建成
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("SAP 登录管理器")
            .with_icon(icon)
            .build()
            .map_err(|e| e.to_string())?;

        let (wake_hotkey, degraded_reason) = match shortcut
            .map(|text| parse_wake_hotkey(text).and_then(|key| RegisteredHotkey::new(key, text)))
            .transpose()
        {
            Ok(hotkey) => (hotkey, None),
            Err(e) => {
                log::warn!("全局热键注册失败，托盘保持可用：{e}");
                (None, Some(e))
            }
        };

        Ok((
            Self {
                _tray: tray,
                wake_hotkey,
                events,
            },
            degraded_reason,
        ))
    }

    pub fn active_wake_hotkey(&self) -> Option<u32> {
        self.wake_hotkey.as_ref().map(|hotkey| hotkey.key.id())
    }
}

struct RegisteredHotkey {
    manager: GlobalHotKeyManager,
    key: HotKey,
}

impl RegisteredHotkey {
    fn new(key: HotKey, label: &str) -> Result<Self, String> {
        let manager = GlobalHotKeyManager::new().map_err(|e| e.to_string())?;
        manager.register(key).map_err(|e| match e {
            global_hotkey::Error::AlreadyRegistered(_) => tf("快捷键 {key} 已被占用。", &[label]),
            _ => tf("无法注册快捷键 {key}：{e}", &[label, &e.to_string()]),
        })?;
        Ok(Self { manager, key })
    }
}

impl Drop for RegisteredHotkey {
    fn drop(&mut self) {
        if let Err(e) = self.manager.unregister(self.key) {
            log::warn!("注销全局热键失败：{e}");
        }
    }
}

fn parse_wake_hotkey(text: &str) -> Result<HotKey, String> {
    let parts: Vec<_> = text
        .split('+')
        .map(|part| {
            let part = part.trim();
            if part.eq_ignore_ascii_case("win") {
                "Super"
            } else {
                part
            }
        })
        .collect();
    parts
        .join("+")
        .parse::<HotKey>()
        .ok()
        .filter(|key| {
            key.mods
                .intersects(Modifiers::CONTROL | Modifiers::ALT | Modifiers::SUPER)
        })
        .ok_or_else(|| t("请输入带 Ctrl、Alt 或 Win 的组合键，例如 Ctrl+Shift+S。").to_string())
}

fn hotkey_label(key: HotKey) -> String {
    let mut parts = Vec::new();
    for (modifier, label) in [
        (Modifiers::CONTROL, "Ctrl"),
        (Modifiers::ALT, "Alt"),
        (Modifiers::SHIFT, "Shift"),
        (Modifiers::SUPER, "Win"),
    ] {
        if key.mods.contains(modifier) {
            parts.push(label);
        }
    }
    let key = key.key.to_string();
    let label = key
        .strip_prefix("Key")
        .or_else(|| key.strip_prefix("Digit"))
        .filter(|suffix| suffix.len() == 1)
        .unwrap_or(&key);
    parts.push(label);
    parts.join("+")
}

pub fn save_wake_hotkey(cx: &mut App, input: Option<&str>) -> Result<(), String> {
    let state = AppState::global_mut(cx);
    let native = state
        .native
        .as_mut()
        .ok_or_else(|| t("当前无法注册全局快捷键。").to_string())?;
    let key = input.map(parse_wake_hotkey).transpose()?;
    let keep_registration = key.map(|key| key.id()) == native.active_wake_hotkey();
    // 新热键先注册。保存失败会释放新注册，旧热键继续生效。
    let pending = match key.filter(|_| !keep_registration) {
        Some(key) => Some(RegisteredHotkey::new(key, &hotkey_label(key))?),
        None => None,
    };
    let label = key.map(hotkey_label);
    settings_cmd::update_settings(&state.store, |settings| settings.wake_hotkey = label)
        .map_err(|e| tf("设置保存失败：{e}", &[&e.to_string()]))?;
    if !keep_registration {
        native.wake_hotkey = pending;
    }
    Ok(())
}

/// 首次运行释放内嵌图标到 data/tray-icon.ico（内容不一致才重写）
fn ensure_icon_file() -> Result<std::path::PathBuf, String> {
    let dir = crate::data_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("tray-icon.ico");
    let need_write = std::fs::read(&path)
        .map(|cur| cur != ICON_BYTES)
        .unwrap_or(true);
    if need_write {
        std::fs::write(&path, ICON_BYTES).map_err(|e| e.to_string())?;
    }
    Ok(path)
}

/// 构建托盘菜单：显示主窗口 | 退出
///
/// 文案走 i18n（按启动时保存的 UI 语言渲染）；托盘菜单在启动时构建一次，
/// 运行中切换语言后需重启应用才会更新托盘文案
fn build_menu() -> Menu {
    let menu = Menu::new();
    let _ = menu.append(&MenuItem::with_id("show", t("显示主窗口"), true, None));
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&MenuItem::with_id("quit", t("退出"), true, None));
    menu
}

/// 当前主界面（锁定时为 None）
fn main_page(cx: &App) -> Option<Entity<MainPage>> {
    AppState::global(cx)
        .main_page
        .clone()
        .and_then(|w| w.upgrade())
}

/// 取主窗口 HWND：经 gpui Window 的 HasWindowHandle 公开 API（Win32 变体）
///
/// 注意：Window 有固有方法 window_handle() -> AnyWindowHandle（遮蔽 trait
/// 同名方法），必须用完全限定语法调用 trait 方法
fn main_hwnd(window: &Window) -> Option<isize> {
    use raw_window_handle::HasWindowHandle;
    // RawWindowHandle 自 0.6 起实现 Copy，无需 clone
    let raw = HasWindowHandle::window_handle(window).ok()?.as_raw();
    match raw {
        raw_window_handle::RawWindowHandle::Win32(h) => Some(h.hwnd.get()),
        _ => None,
    }
}

/// 显示主窗口：隐藏到托盘态先 SW_SHOW（保持原尺寸/位置），再 activate 置前台
///
/// vendor 的 activate 只处理最小化（IsIconic → SW_RESTORE），对 SW_HIDE
/// 隐藏的窗口不会 ShowWindow，SetForegroundWindow 对隐藏窗口无效——
/// 所以这里必须先补 SW_SHOW 再走 activate
pub fn show_main_window(window: &mut Window) {
    use windows_sys::Win32::Foundation::HWND as WinHWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsWindowVisible, ShowWindow, SW_SHOW};
    if let Some(hwnd) = main_hwnd(window) {
        // SAFETY: hwnd 来自 main_hwnd（gpui 主窗口真实 HWND），仅调用
        // IsWindowVisible/ShowWindow 等文档化的窗口查询与显示操作
        unsafe {
            let h = hwnd as WinHWND;
            if IsWindowVisible(h) == 0 {
                ShowWindow(h, SW_SHOW);
            }
        }
    }
    window.activate_window();
}

/// 隐藏主窗口到托盘（SW_HIDE；任务栏图标随之消失，托盘仍驻留）
pub fn hide_main_window(window: &Window) {
    use windows_sys::Win32::Foundation::HWND as WinHWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    if let Some(hwnd) = main_hwnd(window) {
        // SAFETY: hwnd 为 gpui 主窗口真实 HWND，ShowWindow 为文档化窗口操作
        unsafe { ShowWindow(hwnd as WinHWND, SW_HIDE) };
    }
}

/// 最小化到托盘：设置开启且窗口被最小化时，
/// 先 SW_RESTORE 还原到正常尺寸（下次唤回不是最小化态），再 SW_HIDE 到托盘。
/// 已在托盘隐藏态（不可见）则跳过，保证幂等
fn minimize_to_tray(window: &Window, cx: &App) {
    let state = AppState::global(cx);
    if state.native.is_none() || !state.store.lock().settings.minimize_to_tray {
        return;
    }
    let Some(hwnd) = main_hwnd(window) else {
        return;
    };
    // SAFETY: hwnd 为 gpui 主窗口真实 HWND，IsIconic/IsWindowVisible/ShowWindow
    // 均为文档化的窗口状态查询与显示操作
    unsafe {
        use windows_sys::Win32::Foundation::HWND as WinHWND;
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            IsIconic, IsWindowVisible, ShowWindow, SW_HIDE, SW_RESTORE,
        };
        let h = hwnd as WinHWND;
        if IsIconic(h) != 0 && IsWindowVisible(h) != 0 {
            ShowWindow(h, SW_RESTORE);
            ShowWindow(h, SW_HIDE);
        }
    }
}

/// GPUI 主线程按到达顺序消费事件，主窗口释放任务时关闭接收端。
pub fn start_event_pump(window: &Window, cx: &mut Context<SapApp>) -> Task<()> {
    let Some(events) = AppState::global_mut(cx)
        .native
        .as_mut()
        .and_then(|native| native.events.take())
    else {
        return Task::ready(());
    };
    // GPUI 的 Windows 平台会在最小化及隐藏时报告 Hidden。事件处理前再查 HWND，
    // 确保窗口仍处于最小化状态，并避免在 visibility observer 中同步切换窗口状态。
    let visibility_sub = window.observe_window_visibility(|visibility, _, _| {
        if visibility == WindowVisibility::Hidden {
            send_event(NativeEvent::Minimized);
        }
    });
    cx.spawn_in(window, async move |_, window| {
        let _visibility = visibility_sub;
        while let Ok(event) = events.recv().await {
            // 直接更新窗口，退出时可读取 SapApp 以检查当前面板与登录状态。
            if window
                .update(|window, cx| handle_event(event, window, cx))
                .ok()
                != Some(true)
            {
                break;
            }
        }
    })
}

fn handle_event(event: NativeEvent, window: &mut Window, cx: &mut App) -> bool {
    if crate::exit_started(cx) {
        return false;
    }
    match event {
        NativeEvent::Show => show_main_window(window),
        NativeEvent::Quit => {
            // 先唤回托盘窗口，让未保存确认能够显示。
            show_main_window(window);
            crate::exit_window(window, cx);
        }
        NativeEvent::Hotkey(id) => {
            let active = AppState::global(cx)
                .native
                .as_ref()
                .and_then(NativeIntegration::active_wake_hotkey);
            if active == Some(id) {
                // 解锁时仅打开快速登录窗口，锁定时唤回主窗口。
                if let Some(page) = main_page(cx) {
                    crate::ui::open_quick_login(page.downgrade(), window, cx);
                } else {
                    show_main_window(window);
                }
            }
        }
        NativeEvent::Minimized => minimize_to_tray(window, cx),
    }
    !crate::exit_started(cx)
}

#[cfg(test)]
mod tests {
    use super::{hotkey_label, parse_wake_hotkey, RegisteredHotkey};

    #[test]
    fn wake_hotkey_accepts_windows_modifiers_and_rejects_plain_keys() {
        for (input, expected) in [
            ("Shift + ctrl + s", "Ctrl+Shift+S"),
            ("Win+Alt+9", "Alt+Win+9"),
            ("Alt+F7", "Alt+F7"),
        ] {
            let key = parse_wake_hotkey(input).unwrap();
            assert_eq!(hotkey_label(key), expected);
            assert_eq!(parse_wake_hotkey(expected).unwrap(), key);
        }
        for invalid in ["", "A", "Shift+S", "Ctrl+", "Ctrl+S+T"] {
            assert!(parse_wake_hotkey(invalid).is_err(), "{invalid:?}");
        }
    }

    #[test]
    fn wake_hotkey_conflict_preserves_registration_and_drop_releases_it() {
        // 组合键刻意选用测试用功能键，避免接管用户已配置的默认热键。
        let label = "Ctrl+Alt+Shift+F23";
        let key = parse_wake_hotkey(label).unwrap();
        let active = RegisteredHotkey::new(key, label).unwrap();
        for _ in 0..2 {
            let error = RegisteredHotkey::new(key, label)
                .err()
                .expect("expected a conflict");
            assert!(error.contains(label));
        }
        drop(active);
        assert!(RegisteredHotkey::new(key, label).is_ok());
    }
}
