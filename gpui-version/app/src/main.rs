// release 构建隐藏控制台窗口（Windows GUI 子系统）；debug 保留控制台便于查看 panic 日志
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

#[cfg(windows)]
mod native_integration;
mod state;
mod ui;
#[cfg(windows)]
mod upgrade_exit;
mod window_state;

use gpui_kit::assets::AllAssets;
use gpui_kit::component::{Root, TitleBar, WindowExt as _};
use gpui_kit::*;
use std::borrow::Cow;

use crate::state::AppState;
use crate::ui::SapApp;
use crate::ui::i18n::tf;

pub use sap_backend::storage::{app_data_dir as data_dir, preview_mode};

pub(crate) const APP_ICON_ASSET: &str = "brand/login-manager.png";

struct AppAssets;

impl AssetSource for AppAssets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == APP_ICON_ASSET {
            Ok(Some(Cow::Borrowed(include_bytes!("../icons/login-manager-v2.png"))))
        } else {
            AllAssets.load(path)
        }
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut assets = AllAssets.list(path)?;
        if APP_ICON_ASSET.starts_with(path) {
            assets.push(APP_ICON_ASSET.into());
        }
        Ok(assets)
    }
}

fn window_title() -> &'static str {
    if preview_mode() {
        "SAP Login Manager - Preview"
    } else {
        "SAP Login Manager"
    }
}

/// 单实例互斥（v1.5.1）：
///
/// 同一会话内已有实例运行时，唤起其主窗口（含托盘隐藏/最小化态）并退出当前
/// 进程——此前无互斥，exe 多入口（原名/SAPLogin）+ 托盘常驻 + 关闭到托盘，
/// 极易堆出多个「只余托盘图标」的僵尸实例，托盘菜单退出也无法清干净。
///
/// 返回的互斥句柄由 main 持有至进程结束（提前释放会让互斥失效）。
#[cfg(windows)]
fn enforce_single_instance() -> windows_sys::Win32::Foundation::HANDLE {
    use windows_sys::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows_sys::Win32::System::Threading::CreateMutexW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        FindWindowW, IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow,
        ShowWindow,
    };

    // Local\ 前缀：会话内唯一（多用户会话互不干扰）
    let mutex_name: Vec<u16> = format!("Local\\{}.SingleInstance\0", window_title())
        .encode_utf16()
        .collect();
    // SAFETY: mutex_name 为 NUL 结尾 UTF-16 缓冲区；不继承句柄、安全属性
    // 为 NULL，返回的互斥句柄由调用方持有至进程结束（随进程回收）
    let handle = unsafe { CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr()) };
    if handle.is_null() {
        // 互斥创建失败（权限/资源异常）不拦启动，退化为旧行为
        return std::ptr::null_mut();
    }
    // 初次创建时 GetLastError 为 0；互斥已存在 = 已有实例在运行
    // SAFETY: 紧跟 CreateMutexW 之后读取线程 last-error，中间无其他
    // Win32 调用干扰（is_null 分支已提前返回）
    if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
        // 唤起已有实例的主窗口（FindWindowW 按标题找，隐藏窗口也能找到；
        // 残留的窗口期僵尸实例没有窗口，找不到则直接退出）
        let title: Vec<u16> = window_title().encode_utf16().chain([0]).collect();
        // SAFETY: title 为 NUL 结尾 UTF-16 缓冲区；hwnd 来自 FindWindowW 且
        // 已判空，ShowWindow/SetForegroundWindow 均为文档化窗口操作
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title.as_ptr());
            if !hwnd.is_null() {
                if IsIconic(hwnd) != 0 {
                    ShowWindow(hwnd, SW_RESTORE);
                } else if IsWindowVisible(hwnd) == 0 {
                    ShowWindow(hwnd, SW_SHOW);
                }
                SetForegroundWindow(hwnd);
            }
        }
        std::process::exit(0);
    }
    handle
}

/// 非 Windows 平台：无互斥，返回 () 占位保持 main 调用形态一致
#[cfg(not(windows))]
fn enforce_single_instance() {}

/// 全局 panic 日志（v1.5.6）：release 版无控制台，panic 直接闪退无痕。
/// 把 panic 信息追加写入 data/panic.log（时间戳 + 代码位置 + 消息），
/// 保留默认钩子（debug 控制台仍可见；release 下 RUST_BACKTRACE=1 仍生效）。
fn install_panic_logger() {
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic payload".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let line = format!("[{ts}] panic at {loc}\n  {msg}\n\n");
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(data_dir().join("panic.log"))
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
        default_hook(info);
    }));
}

/// v5 贯穿性根因修复：接入真实 logger。
///
/// 全仓 `log::warn!` / `log::error!` 此前全部是 no-op（进程内没有任何
/// `set_logger`），导致「只写日志、不通知用户」的分支事实上等于静默吞错。
/// 这里复用 panic.log 的「追加写 data/app.log」模式，不新增依赖；超 2 MiB
/// 简单轮转为 app.log.old，避免长期运行撑爆磁盘。
struct FileLogger {
    path: std::path::PathBuf,
}

impl log::Log for FileLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        if let Ok(meta) = std::fs::metadata(&self.path) {
            if meta.len() > 2 * 1024 * 1024 {
                let _ = std::fs::rename(&self.path, self.path.with_extension("log.old"));
            }
        }
        let ts = chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f");
        let line = format!(
            "[{ts}] {:<5} [{}] {}\n",
            record.level(),
            record.target(),
            record.args()
        );
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.path)
            .and_then(|mut f| std::io::Write::write_all(&mut f, line.as_bytes()));
    }

    fn flush(&self) {}
}

fn install_file_logger() {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    // 一次性泄漏：logger 必须活得和进程一样长（log::set_logger 要求 &'static）
    let logger: &'static FileLogger = Box::leak(Box::new(FileLogger {
        path: dir.join("app.log"),
    }));
    if log::set_logger(logger).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn main() {
    // 先占用单实例互斥，再判断安装是否进行中，与安装器的检查顺序配合。
    let _single_instance_guard = enforce_single_instance();
    #[cfg(windows)]
    if !preview_mode() && upgrade_exit::setup_is_running() {
        return;
    }

    // 日志设施先行安装：后续所有 log::*!（含 backend crate）才会真正落盘
    install_file_logger();
    // panic 日志（后续任何 panic 都会写入 data/panic.log）
    install_panic_logger();

    #[cfg(windows)]
    if _single_instance_guard.is_null() {
        log::warn!("单实例互斥创建失败，允许多实例运行");
    }

    // AllAssets 嵌入完整 Lucide 图标目录（1830 个），供 assets::IconName 全量枚举使用
    let app = gpui_kit::application().with_assets(AppAssets);

    app.run(|cx| {
        // 初始化组件库（必须最先调用）
        gpui_kit::init(cx);

        // 全局状态（存储句柄 + 主题）
        AppState::init(cx);

        // 自启动设置开启时，按当前 exe 路径重写注册表 Run 键（路径自愈：
        // exe 移动/更新位置后注册表不再指向旧路径）
        #[cfg(windows)]
        if !preview_mode() {
            state::sync_auto_start_on_launch(&AppState::global(cx).store);
        }

        // Windows 原生集成：托盘与全局热键拆开初始化（v5 Should #17）。
        // 热键注册失败时仍可从托盘恢复，托盘不可用时从任务栏恢复。
        #[cfg(windows)]
        let startup_notice: Option<String> = if preview_mode() {
            None
        } else {
            let wake_hotkey = AppState::global(cx).store.lock().settings.wake_hotkey.clone();
            match native_integration::NativeIntegration::new(wake_hotkey.as_deref()) {
                Ok((native, degraded)) => {
                    AppState::global_mut(cx).native = Some(native);
                    degraded.map(|e| tf("全局热键注册失败：{e}。托盘菜单仍可唤回窗口。", &[&e]))
                }
                Err(e) => {
                    log::warn!("托盘初始化失败：{e}");
                    Some(tf("托盘初始化失败：{e}。关闭窗口后可从任务栏恢复。", &[&e]))
                }
            }
        };
        #[cfg(not(windows))]
        let startup_notice: Option<String> = None;

        let bounds = window_state::startup_bounds(cx);
        let title = window_title();
        cx.spawn(async move |cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(window_state::minimum_size(bounds.size)),
                kind: WindowKind::Normal,
                // Win11 Mica 材质：DWM 把桌面壁纸降饱和透进窗口（22H2+，Win10 自动回落不透明）。
                // 需配合主题底色半透明（state.rs customize_theme_defaults 的 B3 alpha），
                // 标题栏/活动栏/列表空隙透出 Mica，卡片/弹层保持不透明浮起
                window_background: WindowBackgroundAppearance::MicaBackdrop,
                ..TitleBar::window_options()
            };

            let window = cx
                .open_window(options, |window, cx| {
                    let view = cx.new(|cx| SapApp::new(window, cx));
                    cx.new(|cx| Root::new(view, window, cx))
                })
                .expect("failed to open window");

            window
                .update(cx, |_, window, cx| {
                    window.activate_window();
                    window.set_window_title(title);
                    // v5 Must #1：init_store 读失败时 storage 层已禁止写盘，
                    // 必须把原因直接显示给用户（此前只有 no-op log::error）。
                    if let Some(err) = AppState::global(cx).store.init_error() {
                        let msg = tf(
                            "数据加载失败：{e}。本次会话不会写盘，请排除文件占用/权限后重启应用。",
                            &[err],
                        );
                        window.push_notification(msg, cx);
                    }
                    if let Some(msg) = startup_notice.as_ref() {
                        window.push_notification(msg.clone(), cx);
                    }
                    window.on_window_should_close(cx, |window, cx| {
                        if crate::ui::can_close_window(window, cx) {
                            finish_window_close(window, cx);
                        }
                        false
                    });
                })
                .expect("failed to update window");
        })
        .detach();
    });
}

/// 关窗只收起当前窗口，保留已解锁的会话。
pub(crate) fn finish_window_close(window: &mut Window, cx: &mut App) {
    window_state::persist_current_bounds(window, cx);
    #[cfg(windows)]
    if AppState::global(cx).native.is_some() {
        native_integration::hide_main_window(window);
        return;
    }
    window.minimize_window();
}

/// 从“退出”菜单显式结束应用。
pub(crate) fn exit_window(window: &mut Window, cx: &mut App) {
    if crate::ui::can_finish_window(window, cx, true) {
        finish_window_exit(window, cx);
    }
}

struct ExitStarted;
impl Global for ExitStarted {}

pub(crate) fn exit_started(cx: &App) -> bool {
    cx.try_global::<ExitStarted>().is_some()
}

pub(crate) fn finish_window_exit(window: &mut Window, cx: &mut App) {
    if exit_started(cx) {
        return;
    }
    cx.set_global(ExitStarted);
    window_state::persist_current_bounds(window, cx);
    cx.quit();
}
