//! 全局应用状态

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::theme::ThemeMode;
use gpui_kit::{App, WeakEntity};
use sap_backend::Store;

use crate::ui::SapApp;
use crate::ui::main_page::MainPage;

/// 应用全局状态（GPUI Global）
pub struct AppState {
    /// 存储句柄（跨线程共享）
    pub store: Store,
    /// 主界面弱引用（设置变更后通知主页重渲染）
    pub main_page: Option<WeakEntity<MainPage>>,
    /// 根视图弱引用（子视图绕过 action 焦点链直接打开面板，如分组管理）
    pub weak_app: Option<WeakEntity<SapApp>>,
    /// 最近一次键鼠活动时间（自动锁定计时基准）
    pub last_activity: Rc<RefCell<Instant>>,
    /// Windows 原生集成（系统托盘 + 全局热键），持有即生效
    #[cfg(windows)]
    pub native: Option<crate::native_integration::NativeIntegration>,
}

impl gpui_kit::Global for AppState {}

impl AppState {
    pub fn init(cx: &mut App) {
        let store = Store::init();
        cx.set_global::<AppState>(Self {
            store: store.clone(),
            main_page: None,
            weak_app: None,
            last_activity: Rc::new(RefCell::new(Instant::now())),
            #[cfg(windows)]
            native: None,
        });

        // 根据保存的设置应用主题
        let theme = {
            let s = store.lock();
            s.settings.theme.clone()
        };
        apply_theme(&theme, None, cx);
    }

    pub fn global(cx: &App) -> &Self {
        cx.global::<Self>()
    }

    pub fn global_mut(cx: &mut App) -> &mut Self {
        cx.global_mut::<Self>()
    }
}

/// 记录一次用户活动（重置自动锁定闲置计时）
pub fn touch_activity(cx: &App) {
    *AppState::global(cx).last_activity.borrow_mut() = Instant::now();
}

/// 应用主题："light" | "dark" | "system"
pub fn apply_theme(theme: &str, window: Option<&mut gpui_kit::Window>, cx: &mut App) {
    let mode = match theme {
        "dark" => ThemeMode::Dark,
        "light" => ThemeMode::Light,
        _ => {
            // 跟随系统
            let is_dark = window
                .as_ref()
                .map(|w| w.appearance() == gpui_kit::WindowAppearance::Dark)
                .unwrap_or_else(|| cx.window_appearance() == gpui_kit::WindowAppearance::Dark);
            if is_dark {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            }
        }
    };
    customize_theme_defaults(cx);
    gpui_kit::component::Theme::change(mode, window, cx);
}

/// 覆盖默认主题配置
///
/// gpui_kit 默认浅色主题下 background 与 popover 都接近纯白，弹窗 / 卡片 / 批量栏
/// 与主界面背景"撞色"导致层次缺失（弹窗浮不起来、卡片在列表里看不出区分）。
/// 这里对齐 Tauri 版 `src/styles/global.css` 的三层背景色板：
///
/// - 浅色：bg-primary `#eef0f6` → bg-secondary `#ffffff` → bg-tertiary `#e4e7f0`
/// - 深色：bg-primary `#0a0b14` → bg-secondary `#14161f` → bg-tertiary `#1e2130`
///
/// 同时统一前景 / 弱化文本 / 边框 / 危险色，与 Tauri 版语义一致；primary 改为系统
/// 蓝（默认 gpui_kit 的 primary 是黑白单色，深色下自定义 chip 会白底白字）。
/// 圆角 radius=8、radius_lg=12（弹窗圆角加大）。
fn customize_theme_defaults(cx: &mut App) {
    use gpui_kit::component::Theme;
    if !cx.has_global::<Theme>() {
        Theme::change(ThemeMode::Light, None, cx);
    }
    let theme = Theme::global_mut(cx);

    // Match the approved workspace mockup. Control outlines are stronger than dividers.
    let light = std::rc::Rc::make_mut(&mut theme.light_theme);
    light.colors.background = Some("#FFFFFF".into());
    light.colors.popover = Some("#FFFFFF".into());
    light.colors.secondary = Some("#F6F8FC".into());
    light.colors.sidebar = Some("#FFFFFF".into());
    light.colors.title_bar = Some("#FFFFFF".into());
    light.colors.title_bar_border = Some("#E2E8F0".into());
    light.colors.foreground = Some("#17283D".into());
    light.colors.muted_foreground = Some("#596B80".into());
    light.colors.border = Some("#E2E8F0".into());
    light.colors.input = Some("#73849A".into());
    light.colors.ring = Some("#366DCF".into());
    light.colors.table_head = Some("#F6F8FC".into());
    light.colors.table_head_foreground = Some("#596B80".into());
    light.colors.list_active = Some("#EFF5FF".into());
    light.colors.list_active_border = Some("#90B6F7".into());
    light.colors.danger = Some("#B52736".into());
    light.colors.success = Some("#126C68".into());
    light.colors.warning = Some("#935210".into());
    light.colors.primary = Some("#1957CE".into());
    light.colors.primary_hover = Some("#1443A3".into());
    light.colors.primary_active = Some("#113784".into());
    light.colors.primary_foreground = Some("#FFFFFF".into());
    light.colors.switch = Some("#73849A".into());
    light.font_family = Some("Microsoft YaHei".into());
    light.radius = Some(8);
    light.radius_lg = Some(12);

    let dark = std::rc::Rc::make_mut(&mut theme.dark_theme);
    dark.colors.background = Some("#182132".into());
    dark.colors.popover = Some("#182132".into());
    dark.colors.secondary = Some("#121A29".into());
    dark.colors.sidebar = Some("#182132".into());
    dark.colors.title_bar = Some("#182132".into());
    dark.colors.title_bar_border = Some("#354156".into());
    dark.colors.foreground = Some("#F0F4FB".into());
    dark.colors.muted_foreground = Some("#A8B6C9".into());
    dark.colors.border = Some("#354156".into());
    dark.colors.input = Some("#8898AF".into());
    dark.colors.ring = Some("#7EAAED".into());
    dark.colors.table_head = Some("#121A29".into());
    dark.colors.table_head_foreground = Some("#A8B6C9".into());
    dark.colors.list_active = Some("#203656".into());
    dark.colors.list_active_border = Some("#508AD7".into());
    dark.colors.danger = Some("#FF909A".into());
    dark.colors.success = Some("#63D7CC".into());
    dark.colors.warning = Some("#FFD693".into());
    dark.colors.primary = Some("#2E6BE6".into());
    dark.colors.primary_hover = Some("#2358C4".into());
    dark.colors.primary_active = Some("#194797".into());
    dark.colors.primary_foreground = Some("#FFFFFF".into());
    dark.colors.switch = Some("#697B94".into());
    dark.font_family = Some("Microsoft YaHei".into());
    dark.radius = Some(8);
    dark.radius_lg = Some(12);

    // 通知弹窗（toast）移至右下角：kit 默认 TopRight 出现在窗口顶部，
    // 382px 宽的 toast 会盖住面板标题（如"分组管理"，用户反馈截图）。
    // Theme::change 切主题时的 apply_config 不重置 notification 字段，
    // 这里设置一次即可长期生效；margins 沿用默认（距边 16px）。
    theme.notification.placement = gpui_kit::gpui::Anchor::BottomRight;
}

/// 开机自启：写 Windows 注册表 Run 键（HKCU）。
/// 返回 Err 时调用方不得保存设置——开关必须与注册表事实一致，
/// 否则 UI 显示已开启而系统实际不会自启。
#[cfg(windows)]
pub fn set_auto_start(enabled: bool) -> Result<(), String> {
    if crate::preview_mode() {
        return Err("预览模式下无法修改 Windows 开机启动设置。".into());
    }
    use winreg::RegKey;
    use winreg::enums::*;
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    let run = hkcu
        .open_subkey_with_flags(
            r"Software\Microsoft\Windows\CurrentVersion\Run",
            KEY_SET_VALUE,
        )
        .map_err(|e| format!("无法打开注册表 Run 键: {e}"))?;
    if enabled {
        let exe = std::env::current_exe().map_err(|e| format!("无法获取当前 exe 路径: {e}"))?;
        run.set_value(
            "SAPLoginManager",
            &std::ffi::OsString::from(exe.to_string_lossy().to_string()),
        )
        .map_err(|e| format!("写入注册表出错: {e}"))?;
    } else if let Err(e) = run.delete_value("SAPLoginManager") {
        // 值不存在（ERROR_FILE_NOT_FOUND）视为已取消，其余报错
        if e.kind() != std::io::ErrorKind::NotFound {
            return Err(format!("删除注册表值出错: {e}"));
        }
    }
    Ok(())
}

/// 启动时按设置同步自启动注册表项：开启状态下重写 exe 路径，
/// 修复 exe 位置变更后注册表指向旧路径导致自启失效的问题
#[cfg(windows)]
pub fn sync_auto_start_on_launch(store: &Store) {
    let enabled = {
        let s = store.lock();
        s.settings.auto_start
    };
    if enabled {
        if let Err(e) = set_auto_start(true) {
            log::warn!("启动同步开机自启失败: {e}");
        }
    }
}
