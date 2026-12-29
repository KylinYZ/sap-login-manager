//! SAP Login Manager - GPUI 版 UI
//!
//! 根视图：解锁页 / 主界面路由 + 顶栏 + Dialog / Notification 层

pub mod cred_filter;
pub mod credential_card;
pub mod credential_form;
pub mod group_manager;
pub mod i18n;
pub mod main_page;
mod panels;
pub(crate) mod quick_login;
pub mod sap_import;
#[cfg(windows)]
mod sap_gui_download;
mod sapconfig_page;
pub mod script_library;
#[cfg(windows)]
mod shortcut_import;
pub mod settings_page;
pub mod tokens;
pub mod unlock_page;

pub(crate) use panels::export::segmented_item;
pub use panels::{AboutPanel, BackupImportPanel, ExportPanel};

/// 功能开关：脚本库（📜 活动栏入口）。
/// 临时隐藏入口时置 `false`（代码保留，可随时恢复）；重新启用改回 `true`。
const FEATURE_SCRIPT_LIBRARY: bool = false;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::InputState,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use i18n::{t, tf};

use crate::state::AppState;
use sap_backend::commands::auth;
use sap_backend::models::ViewMode;
use secrecy::{ExposeSecret as _, SecretBox, SecretString};
use zeroize::Zeroizing;

/// 主密码在 app 内传递的受保护类型：析构自动清零。
/// 全链路（SapApp → MainPage/CredentialForm/SettingsPage/UnlockPage）统一使用，
/// 避免任何裸 `String` 副本滞留堆内存。
pub type MasterSecret = Zeroizing<String>;

actions!(
    sap_app,
    [
        /// 打开设置
        OpenSettings,
        /// 导出凭据
        ExportCredentials,
        /// 打开 SAP 配置导入
        ImportFromSap,
        /// 锁定应用
        LockApp,
        /// 关于
        ShowAbout,
        /// 快速登录（Ctrl+K）
        OpenQuickLogin,
        /// 打开脚本库（P4：左侧活动栏入口，管理 SAP GUI 脚本）
        OpenScriptLibrary
    ]
);

/// 语言切换后重烘焙构造期写入的静态文案（v1.5.5）
///
/// InputState 的 placeholder 在实体构造时一次性写入，window.refresh()
/// 重渲染不会更新它；设置页切换语言后经此路径让 MainPage 重写搜索框
/// 占位符（其余输入框均为打开时重建，无需处理）。
pub(crate) fn request_language_refresh(window: &mut Window, cx: &mut App) {
    if let Some(app) = AppState::global(cx)
        .weak_app
        .clone()
        .and_then(|w| w.upgrade())
    {
        app.update(cx, |app, cx| {
            if let Some(page) = app.main_page.clone() {
                page.update(cx, |page, cx| page.on_language_changed(window, cx));
            }
        });
    }
}

#[cfg(windows)]
fn import_windows_shortcut(window: &mut Window, cx: &mut App) {
    let Some(paths) = rfd::FileDialog::new()
        .set_title(t("选择 SAP 快捷方式"))
        .add_filter("Windows shortcut", &["lnk"])
        .pick_files()
    else {
        return;
    };
    if paths.is_empty() {
        return;
    }
    if let Some(app) = AppState::global(cx)
        .weak_app
        .clone()
        .and_then(|app| app.upgrade())
    {
        app.update(cx, |app, cx| {
            let Some(main) = app.main_page.as_ref().map(|page| page.downgrade()) else {
                return;
            };
            let weak_app = cx.entity().downgrade();
            let page = cx.new(|cx| {
                shortcut_import::ShortcutImportPage::new(paths, main, weak_app, window, cx)
            });
            app.open_panel(t("快捷方式导入预览"), "shortcut-import", page.into(), window, cx);
        });
    }
}

/// 阻断性错误保留当前页面和输入，直到用户确认。
fn show_operation_error(
    window: &mut Window,
    cx: &mut App,
    title: &'static str,
    message: String,
    next_step: &'static str,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let message = message.clone();
        dialog
            .title(title)
            .min_w(px(340.))
            .content(move |content, _, _| {
                content.child(
                    v_flex()
                        .gap_3()
                        .child(div().child(message.clone()))
                        .child(div().child(next_step))
                        .child(
                            h_flex().justify_end().child(
                                Button::new("operation-error-ok")
                                    .primary()
                                    .label(t("确定"))
                                    .on_click(|_, window, cx| window.close_dialog(cx)),
                            ),
                        ),
                )
            })
    });
}

/// 从任意子视图打开凭据表单右侧面板（新增/编辑通用）——薄封装：
/// 经根视图 update 转调 open_credential_inplace（表单构建唯一实现，
/// 消除两份逐行重复的表单创建逻辑）
pub fn open_credential_panel(cred_id: Option<String>, window: &mut Window, cx: &mut App) {
    let Some(app) = AppState::global(cx)
        .weak_app
        .clone()
        .and_then(|w| w.upgrade())
    else {
        return;
    };
    app.update(cx, |app, cx| {
        app.open_credential_inplace(cred_id, window, cx)
    });
}

/// 应用根视图
pub struct SapApp {
    focus_handle: FocusHandle,
    /// 运行时主密码（解锁后驻留内存；SecretString Drop 时自动清零，Debug 打码）
    master_password: Option<SecretString>,
    /// 解锁页（锁定时显示）
    unlock_page: Entity<unlock_page::UnlockPage>,
    /// 主界面（解锁后创建）
    main_page: Option<Entity<main_page::MainPage>>,
    quick_workspace: Option<Entity<quick_login::QuickLogin>>,
    /// 主界面搜索框句柄：全局快捷搜索使用同一 `Entity<InputState>`（搜索框上移自绘标题栏；
    /// 解锁成功创建 MainPage 后由 search_input_handle() 交出）
    search_input: Option<Entity<InputState>>,
    /// 当前激活的右侧面板（None = 显示 MainPage；Some = 显示面板）
    active_panel: Option<AnyView>,
    /// 面板标题（用于面板标题栏）
    panel_title: Option<String>,
    /// 面板种类（活动栏按钮激活高亮用："add"/"import"/"export"/"settings"/"about"）
    panel_kind: Option<&'static str>,
    /// 系统深浅色变化订阅（theme=system 时跟随系统切换，需保活防取消）
    _appearance_sub: Subscription,
    workspace_visible: bool,
    _main_observer: Option<Subscription>,
    #[cfg(windows)]
    connection_update: Option<(String, sap_backend::sapconfig::ConfigFile)>,
    #[cfg(windows)]
    connection_check: Option<Task<()>>,
    #[cfg(windows)]
    _native_events: Task<()>,
    #[cfg(windows)]
    _upgrade_requests: Option<Task<()>>,
}

impl SapApp {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = AppState::global(cx).store.clone();
        // 载入界面语言（zh/en）
        i18n::set_lang(&store.lock().settings.ui_language.clone());
        // 首次使用判定：存储中尚未设置主密码。
        // fail-secure：读取失败当作"已设置"处理（走解锁页而非设置向导），
        // 防止 store 读取抖动时用户重设主密码覆盖已有加密数据。
        let is_setup = !auth::is_password_set(&store).unwrap_or(true);

        let weak_app = cx.entity().downgrade();
        let unlock_page =
            cx.new(|cx| unlock_page::UnlockPage::new(is_setup, weak_app, window, cx));
        #[cfg(windows)]
        if !is_setup && !cfg!(test) && auth::auto_unlock_enabled() {
            let page = unlock_page.clone();
            window.defer(cx, move |window, cx| {
                page.update(cx, |page, cx| page.start_auto_unlock(window, cx));
            });
        }

        #[cfg(windows)]
        let _native_events = crate::native_integration::start_event_pump(window, cx);

        #[cfg(windows)]
        let _upgrade_requests = if !crate::preview_mode() && !cfg!(test) {
            crate::upgrade_exit::listen(window, cx)
        } else {
            None
        };

        // 根视图弱引用：供子视图直接打开面板（绕过 action 焦点链）
        AppState::global_mut(cx).weak_app = Some(cx.entity().downgrade());

        // 系统深浅色变化监听：主题=跟随系统时自动切换（gpui 平台层收 WM_SETTINGCHANGE）
        let _appearance_sub = window.observe_window_appearance({
            let store = store.clone();
            move |window, cx| {
                let mode = store.lock().settings.theme.clone();
                if mode == "system" {
                    crate::state::apply_theme("system", Some(window), cx);
                }
            }
        });

        Self {
            focus_handle: cx.focus_handle(),
            master_password: None,
            unlock_page,
            main_page: None,
            quick_workspace: None,
            search_input: None,
            active_panel: None,
            panel_title: None,
            panel_kind: None,
            _appearance_sub,
            workspace_visible: false,
            _main_observer: None,
            #[cfg(windows)]
            connection_update: None,
            #[cfg(windows)]
            connection_check: None,
            #[cfg(windows)]
            _native_events,
            #[cfg(windows)]
            _upgrade_requests,
        }
    }

    /// 解锁成功：记录主密码并切换到主界面。
    /// 主密码以受保护类型（MasterSecret/SecretBox）传递：副本各自析构自动清零，
    /// 全链路不再保留裸 `String`。
    pub fn unlock(&mut self, password: MasterSecret, window: &mut Window, cx: &mut Context<Self>) {
        self.master_password = Some(SecretBox::new(password.as_str().into()));
        let page = cx.new(|cx| main_page::MainPage::new(password, window, cx));
        AppState::global_mut(cx).main_page = Some(page.downgrade());
        self.search_input = Some(page.read(cx).search_input_handle());
        self._main_observer = Some(cx.observe(&page, |_, _, cx| cx.notify()));
        if AppState::global(cx).store.lock().settings.view_mode == ViewMode::QuickLogin {
            match quick_login::QuickLogin::workspace(page.downgrade(), window, cx) {
                Ok(view) => self.quick_workspace = Some(view),
                Err(error) => quick_login::show_open_error(window, cx, error),
            }
        }
        self.main_page = Some(page);
        #[cfg(windows)]
        if !crate::preview_mode() && !cfg!(test) {
            self.check_connection_updates(false, window, cx);
        }
        cx.notify();
    }

    /// 打开凭据表单面板（SapApp 固有方法，供自身 listener 调用）
    ///
    /// 注意：活动栏按钮的 on_click 处于 SapApp 自身的可变借用中，
    /// 这里必须直接操作 self；若走 open_credential_panel（weak_app.upgrade
    /// + app.update）会对同一实体嵌套 update，GPUI 直接 panic 闪退。
    pub fn open_credential_inplace(
        &mut self,
        cred_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editing = cred_id.and_then(|id| {
            let s = AppState::global(cx).store.lock();
            s.credentials.iter().find(|c| c.id == id).cloned()
        });
        self.open_credential_draft(editing, window, cx);
    }

    fn open_credential_draft(
        &mut self,
        draft: Option<sap_backend::models::Credential>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_connection_form(draft, false, window, cx);
    }

    fn open_landscape_draft(
        &mut self,
        draft: sap_backend::models::Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_connection_form(Some(draft), true, window, cx);
    }

    fn open_connection_form(
        &mut self,
        draft: Option<sap_backend::models::Credential>,
        landscape: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_edit = draft
            .as_ref()
            .is_some_and(|credential| !credential.id.is_empty());
        let Some(main_page) = self.main_page.clone() else {
            return;
        };
        let mp = self.master_password();
        let form = cx.new(|cx| {
            let mut form =
                credential_form::CredentialForm::new(draft, mp, main_page.downgrade(), window, cx);
            if landscape {
                form.mark_landscape_draft();
            }
            form
        });
        let title = if is_edit {
            t("编辑凭据")
        } else {
            t("新增凭据")
        };
        self.open_panel(title, "add", form.into(), window, cx);
    }

    /// 锁定：清除主密码并回到解锁页
    pub fn lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // SecretString Drop 时自动把缓冲区覆写为 0（显式置 None 触发）
        self.master_password = None;
        self.main_page = None;
        self.quick_workspace = None;
        self._main_observer = None;
        #[cfg(windows)]
        {
            self.connection_update = None;
            self.connection_check = None;
            sap_gui_download::set_subscription_package(cx, None);
        }
        // v4 Must #4：锁定必须一次复位全部关联状态。否则 active_panel 仍强引用
        // 含 MasterSecret 的表单/导出面板，主密码副本在整个锁定期驻留；
        // 解锁后 main_page 重建，旧面板会被重新渲染出来。
        self.active_panel = None;
        self.panel_title = None;
        self.panel_kind = None;
        self.search_input = None;
        AppState::global_mut(cx).main_page = None;
        quick_login::close_popup(cx);

        let weak_app = cx.entity().downgrade();
        self.unlock_page = cx.new(|cx| unlock_page::UnlockPage::new(false, weak_app, window, cx));
        cx.notify();
    }

    /// v5 Should #2：改主密码成功后强制重新认证。
    ///
    /// 会话里 `master_password` / `MainPage.master_password`
    /// / 已打开表单的 `MasterSecret` 都是旧密码副本，逐个刷新会漏；统一回到
    /// 解锁页重建，避免此后所有写入一律 `BadMasterPassword` 却只提示「密码错误」。
    pub fn relock_after_password_change(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.lock(window, cx);
    }

    /// 主密码受保护副本：`Zeroizing` 析构自动清零，调用方持有的副本不再裸留堆上
    fn master_password(&self) -> MasterSecret {
        self.master_password
            .as_ref()
            .map(|s| MasterSecret::new(s.expose_secret().to_string()))
            .unwrap_or_else(|| MasterSecret::new(String::new()))
    }

    /// 切换窗口置顶（Win32 SetWindowPos；状态存内存，应用重启后复位）
    fn title_control_btn(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        icon: IconName,
        area: gpui::WindowControlArea,
        danger: bool,
    ) -> AnyElement {
        let (hover_bg, hover_fg): (gpui_kit::Hsla, gpui_kit::Hsla) = if danger {
            (rgba(0xC42B1CFF).into(), rgba(0xFFFFFFFF).into())
        } else {
            (cx.theme().secondary, cx.theme().foreground)
        };
        // v1.5.9 修复（关闭钮右上角红色缺失）：此前 island 态给关闭钮加了
        // rounded_tr(radius_lg=8px)，那是旧「顶岛」设计的残留——当时红底需要
        // 避开顶岛圆角。v1.5.7 起 island 改为「直角 chrome + 浮起内容岛」：
        // 关闭钮贴在**窗口**直角上，而内容岛边框圆角内缩 ISLAND_GAP(6px) 自成
        // 一角，红底圆角与边框圆角两角不重合，红底右上角缺一小块（既不被红底
        // 覆盖、也不被边框覆盖）。现统一方形贴角（与 classic 一致），红底完整
        // 铺满右上角；Win11 DWM 对顶层窗口的圆角裁切仍由系统负责。
        h_flex()
            .id(id)
            .w(px(44.))
            .h_full()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .text_color(cx.theme().muted_foreground)
            .hover(move |s| s.bg(hover_bg).text_color(hover_fg))
            .window_control_area(area)
            .child(Icon::new(icon).size_4())
            .into_any_element()
    }

    /// 宽窗口显示常用操作，窄窗口为拖动和原生窗控留出空间。
    fn render_title_bar(&self, window: &Window, cx: &Context<Self>, panel_title: Option<String>) -> AnyElement {
        let roomy = window.viewport_size().width >= px(740.);
        let has_panel = panel_title.is_some();
        let quick_workspace = self.quick_workspace.is_some();
        h_flex()
            .flex_none()
            .h(px(52.))
            .pl_4()
            .gap_2()
            .items_center()
            .bg(cx.theme().title_bar)
            .border_b_1()
            .border_color(cx.theme().title_bar_border)
            .when(has_panel, |row| {
                row.child(
                    Button::new("panel-back")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowLeft)
                        .tooltip(t("返回主界面 (Esc)"))
                        .on_click(cx.listener(Self::close_panel)),
                )
            })
            .when(!has_panel, |row| {
                row.child(img(crate::APP_ICON_ASSET).size_7().flex_none())
            })
            .child(
                div()
                    .id("titlebar-drag")
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .window_control_area(gpui::WindowControlArea::Drag)
                    .child(
                        div()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(tokens::TS_LG))
                            .child(panel_title.unwrap_or_else(|| {
                                if quick_workspace { t("快速登录") } else { t("SAP 登录管理器") }.into()
                            })),
                    ),
            )
            .when(!has_panel && self.main_page.is_some() && !quick_workspace, |row| {
                row.child(
                    Button::new("title-quick-login")
                        .debug_selector(|| "title-quick-login".into())
                        .ghost()
                        .small()
                        .icon(IconName::Zap)
                        .tooltip(t("快速登录"))
                        .accessibility_label(t("快速登录"))
                        .when(roomy, |button| button.label(t("快速登录")))
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.set_mode(ViewMode::QuickLogin, window, cx);
                        })),
                )
                .child(
                    Button::new("title-settings")
                        .ghost()
                        .small()
                        .icon(IconName::Settings)
                        .tooltip(t("设置"))
                        .when(roomy, |button| button.label(t("设置")))
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.open_settings(&OpenSettings, window, cx);
                        })),
                )
                .child(self.workspace_menu(cx))
            })
            .when(!has_panel && quick_workspace, |row| {
                row.child(
                    Button::new("title-manage-connections")
                        .debug_selector(|| "title-manage-connections".into())
                        .small()
                        .ghost()
                        .icon(IconName::LayoutGrid)
                        .label(t("管理连接"))
                        .on_click(cx.listener(|app, _, window, cx| {
                            app.set_mode(ViewMode::Full, window, cx);
                        })),
                )
            })
            .when(!quick_workspace && self.show_connection_update(has_panel), |row| {
                row.child(
                    Button::new("title-connection-update")
                        .ghost()
                        .small()
                        .label(t("连接有更新"))
                        .on_click(cx.listener(|app, _, window, cx| {
                            #[cfg(windows)]
                            app.open_connection_update(window, cx);
                        })),
                )
            })
            .child(
                h_flex()
                    .flex_none()
                    .h_full()
                    .child(self.title_control_btn(
                        cx,
                        "tb-min",
                        IconName::Minus,
                        WindowControlArea::Min,
                        false,
                    ))
                    .child(self.title_control_btn(
                        cx,
                        "tb-max",
                        IconName::Square,
                        WindowControlArea::Max,
                        false,
                    ))
                    .child(self.title_control_btn(
                        cx,
                        "tb-close",
                        IconName::X,
                        WindowControlArea::Close,
                        true,
                    )),
            )
            .into_any_element()
    }

    /// 打开设置面板（替代弹窗）
    fn open_settings(&mut self, _: &OpenSettings, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.new(|cx| settings_page::SettingsPage::new(window, cx));
        self.open_panel(t("设置"), "settings", page.into(), window, cx);
    }

    fn show_connection_update(&self, has_panel: bool) -> bool {
        #[cfg(windows)]
        { !has_panel && self.connection_update.is_some() }
        #[cfg(not(windows))]
        { let _ = has_panel; false }
    }

    #[cfg(windows)]
    fn check_connection_updates(
        &mut self,
        manual: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use sap_backend::sapconfig;

        if self.main_page.is_none() || self.connection_check.is_some() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        let url = store.lock().settings.connection_config_url.clone();
        let Some(url) = url else {
            if manual {
                show_operation_error(window, cx, t("尚未设置连接清单地址"),
                    t("请在设置的连接更新区域填写事业部清单地址。").to_owned(),
                    t("请先保存地址，再检查更新。"));
            }
            return;
        };
        if manual {
            window.push_notification(t("正在检查连接更新…"), cx);
        }
        self.connection_check = Some(cx.spawn_in(window, async move |this, window| {
            let request_url = url.clone();
            let result = window.background_executor().spawn(async move {
                let file = sapconfig::fetch(&request_url)?;
                let rows = sapconfig::preview_subscription(&store, &file, &request_url)?;
                Ok::<_, sap_backend::commands::CommandError>((file, rows))
            }).await;
            let _ = this.update_in(window, |app, window, cx| {
                app.connection_check = None;
                if app.main_page.is_none() || AppState::global(cx).store.lock()
                    .settings.connection_config_url.as_deref() != Some(url.as_str()) {
                    return;
                }
                if let Ok((file, _)) = &result {
                    sap_gui_download::set_subscription_package(cx, file.sap_gui_download_url().map(str::to_owned));
                }
                match result {
                    Ok((file, rows)) if rows.iter().any(|row| row.status.has_pending_update()) => {
                        app.connection_update = Some((url, file));
                        if manual && !window.has_active_dialog(cx) {
                            app.open_connection_update(window, cx);
                        }
                    }
                    Ok(_) => {
                        app.connection_update = None;
                        if manual {
                            window.push_notification(t("连接清单没有更新。"), cx);
                        }
                    }
                    Err(error) => show_operation_error(window, cx, t("连接更新检查失败"),
                        error.to_string(), t("可继续使用本机连接。请核对网络和清单地址后重试。")),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    #[cfg(windows)]
    fn open_connection_update(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some((url, file)), Some(main)) = (&self.connection_update, &self.main_page) else {
            return;
        };
        let source = sapconfig_page::ConfigSource::Subscription(url.clone());
        let rows = sap_backend::sapconfig::preview_subscription(&AppState::global(cx).store, file, url);
        let rows = match rows {
            Ok(rows) => rows,
            Err(error) => {
                self.connection_update = None;
                show_operation_error(window, cx, t("连接更新检查失败"), error.to_string(),
                    t("可继续使用本机连接。请核对网络和清单地址后重试。"));
                cx.notify();
                return;
            }
        };
        let main = main.downgrade();
        let weak = cx.entity().downgrade();
        let page = cx.new(|cx| sapconfig_page::SapConfigImportPage::new(source, rows, main, weak, window, cx));
        self.open_panel(t("连接更新预览"), "sapconfig", page.into(), window, cx);
    }

    #[cfg(windows)]
    fn refresh_connection_update(&mut self, cx: &App) {
        use sap_backend::sapconfig;
        if let Some((url, file)) = &self.connection_update {
            if !sapconfig::preview_subscription(&AppState::global(cx).store, file, url)
                .is_ok_and(|rows| rows.iter().any(|row| row.status.has_pending_update()))
            {
                self.connection_update = None;
            }
        }
    }

    #[cfg(windows)]
    fn connection_subscription_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_check = None;
        self.connection_update = None;
        sap_gui_download::set_subscription_package(cx, None);
        self.check_connection_updates(false, window, cx);
        cx.notify();
    }

    /// 打开 SAP 配置导入面板
    fn open_sap_import(&mut self, _: &ImportFromSap, window: &mut Window, cx: &mut Context<Self>) {
        let Some(main_page) = self.main_page.clone() else {
            return;
        };
        let main_page = main_page.downgrade();
        let weak_app = cx.entity().downgrade();
        let page = cx.new(|cx| sap_import::SapImportPage::new(main_page, weak_app, window, cx));
        self.open_panel(t("从本机 SAP GUI 获取"), "import", page.into(), window, cx);
    }

    /// 导出凭据面板
    fn open_export(&mut self, _: &ExportCredentials, window: &mut Window, cx: &mut Context<Self>) {
        let pw_state = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t("输入主密码以验证"))
        });
        let pw_for_click = pw_state.clone();
        let weak_app = cx.entity().downgrade();
        let cred_count = {
            let s = AppState::global(cx).store.lock();
            s.credentials.len()
        };
        let panel = cx.new(|cx| ExportPanel::new(pw_state, pw_for_click, cred_count, weak_app, cx));
        self.open_panel(t("导出凭据"), "export", panel.into(), window, cx);
    }

    /// 打开脚本库面板（P4：SAP GUI 脚本管理——导入 .vbs / 运行 / 绑定凭据 / 会话感知执行）
    pub(crate) fn open_script_library(
        &mut self,
        _: &OpenScriptLibrary,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let page = cx.new(script_library::ScriptLibraryPanel::new);
        self.open_panel(
            t("脚本库"),
            script_library::SCRIPT_PANEL_KIND,
            page.into(),
            window,
            cx,
        );
    }

    /// 锁定应用（快捷键 Ctrl+L 触发）
    fn lock_app_action(&mut self, _: &LockApp, window: &mut Window, cx: &mut Context<Self>) {
        self.request_lock(window, cx);
    }

    fn request_lock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.main_page.is_none() || window.has_active_dialog(cx) {
            return;
        }
        if self.finish_is_busy(cx, true) {
            show_operation_error(
                window,
                cx,
                t("暂不能锁定"),
                t("当前有操作正在进行。").into(),
                t("请等待操作完成后再锁定。"),
            );
            return;
        }
        if self.has_unsaved_panel(cx) {
            let app = cx.entity().downgrade();
            credential_form::CredentialForm::confirm_discard(window, cx, move |window, cx| {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |app, cx| app.lock(window, cx));
                }
            });
        } else {
            self.lock(window, cx);
        }
    }

    /// 关于面板
    fn show_about(&mut self, _: &ShowAbout, window: &mut Window, cx: &mut Context<Self>) {
        let version = env!("CARGO_PKG_VERSION").to_string();
        let panel = cx.new(|cx| AboutPanel::new(version, window, cx));
        self.open_panel(t("关于"), "about", panel.into(), window, cx);
    }

    fn open_quick_login(&mut self, _: &OpenQuickLogin, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_panel.is_none() {
            if let Some(view) = self.quick_workspace.as_ref() {
                view.read(cx).search_focus(cx).focus(window, cx);
                return;
            }
        }
        if let Some(page) = self.main_page.as_ref() {
            quick_login::open(page.downgrade(), window, cx);
        }
    }

    /// 打开右侧面板（替代弹窗）：存储 AnyView + 标题 + 种类（活动栏高亮）
    fn open_panel(
        &mut self,
        title: &str,
        kind: &'static str,
        view: AnyView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.import_is_committing(cx) {
            return;
        }
        if self.active_form().is_some_and(|form| form.read(cx).is_saving()) {
            return;
        }
        if self.has_unsaved_panel(cx) {
            let app = cx.entity().downgrade();
            let title = title.to_owned();
            credential_form::CredentialForm::confirm_discard(window, cx, move |_, cx| {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |app, cx| app.set_panel(&title, kind, view.clone(), cx));
                }
            });
            return;
        }
        self.set_panel(title, kind, view, cx);
    }

    fn set_panel(
        &mut self,
        title: &str,
        kind: &'static str,
        view: AnyView,
        cx: &mut Context<Self>,
    ) {
        self.active_panel = Some(view);
        self.panel_title = Some(title.to_string());
        self.panel_kind = Some(kind);
        cx.notify();
    }

    /// 关闭面板，回到主界面
    fn close_panel(&mut self, _: &ClickEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.request_close_panel(window, cx);
    }

    fn request_close_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.import_is_committing(cx) {
            return;
        }
        let form = self.active_form();
        if let Some(form) = form {
            window.defer(cx, move |window, cx| {
                form.update(cx, |form, cx| form.request_close(window, cx));
            });
        } else if self.has_unsaved_panel(cx) {
            let app = cx.entity().downgrade();
            credential_form::CredentialForm::confirm_discard(window, cx, move |_, cx| {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |app, cx| app.close_panel_impl(cx));
                }
            });
        } else {
            self.close_panel_impl(cx);
        }
    }

    /// 已确认关闭，回到连接列表。
    fn close_panel_impl(&mut self, cx: &mut Context<Self>) {
        self.active_panel = None;
        self.panel_title = None;
        self.panel_kind = None;
        if let Some(view) = &self.quick_workspace {
            view.update(cx, |view, cx| view.refresh_connections(cx));
        }
        cx.notify();
    }

    /// 全局即打即搜（v1.5.7 方案 A）：**仅凭据列表（主界面）态**生效——焦点
    /// 不在任何输入框时，直接敲字母/数字/空格即写入搜索框并执行搜索——首字符
    /// 经此劫持（焦点自动落入搜索框），后续字符由 Input 正常接收。面板态不
    /// 劫持（v1.5.7 回退：面板页任务单一，打字劫持会误触跳走丢失上下文；
    /// 全局搜索语义归还 Ctrl+K 快速登录）。
    ///
    /// 边界：
    /// - 锁定态不劫持（lock() 已清 main_page）；面板态不劫持（上方判断）
    /// - 焦点在任何输入框（搜索框/凭据表单/解锁页密码框等）
    ///   时不劫持：文本经 InputHandler 提交而非 key_down 冒泡，这里再写
    ///   会双写——focused_input 覆盖 Input/Textarea/Editor/Otp 全部形态
    /// - 仅劫持字母/数字/空格：数字行上排符号无法从 keystroke 还原
    ///   （shift+2 键面报 "2" 实际是 "@"），符号请点击搜索框后输入
    /// - IME 组合中的按键不产生普通 keydown，中文输入法不受影响
    /// - 带 Ctrl/Alt/平台键的组合键放行（其余快捷键不受影响）
    fn type_to_search(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (Some(page), Some(search)) = (self.main_page.clone(), self.search_input.clone()) else {
            return;
        };
        if self.active_panel.is_some() || self.quick_workspace.is_some() {
            return;
        }
        let mods = &event.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform {
            return;
        }
        let typed: String = if event.keystroke.key == "space" {
            " ".to_string()
        } else {
            let key: &str = &event.keystroke.key;
            let Some(ch) = key.chars().next() else {
                return;
            };
            if key.len() != 1 || !ch.is_ascii_alphanumeric() {
                return;
            }
            if mods.shift {
                // gpui 键面值不反映 shift 映射（注释先例：shift+2 报 "2" 实际
                // 是 "@"）——字母可安全大写还原，数字/符号无法还原出真实
                // 键面字符，劫持会把 "2" 当 "@" 写入搜索词（脏数据），放行
                if !ch.is_ascii_alphabetic() {
                    return;
                }
                ch.to_ascii_uppercase().to_string()
            } else {
                ch.to_string()
            }
        };
        if window.focused_input(cx).is_some() {
            return;
        }
        cx.stop_propagation();
        // set_value 自带聚焦，但 emit_events=false 不发 Change——
        // 手动执行与订阅一致的搜索语义（劫持即开启新搜索，覆盖旧词）
        search.update(cx, |s, cx| {
            s.set_value(typed.as_str(), window, cx);
        });
        if self.active_panel.is_some() {
            self.close_panel_impl(cx);
        }
        page.update(cx, |p, cx| p.apply_search(&typed, cx));
    }

    fn import_is_committing(&self, cx: &App) -> bool {
        let landscape = self.active_panel
            .clone()
            .and_then(|panel| panel.downcast::<sap_import::SapImportPage>().ok())
            .is_some_and(|page| page.read(cx).is_committing(cx));
        #[cfg(windows)]
        let shortcut = self.active_panel
            .clone()
            .and_then(|panel| panel.downcast::<shortcut_import::ShortcutImportPage>().ok())
            .is_some_and(|page| page.read(cx).is_committing());
        #[cfg(not(windows))]
        let shortcut = false;
        let config = self.active_panel
            .clone()
            .and_then(|panel| panel.downcast::<sapconfig_page::SapConfigImportPage>().ok())
            .is_some_and(|page| page.read(cx).is_committing());
        landscape || shortcut || config
    }

    fn active_form(&self) -> Option<Entity<credential_form::CredentialForm>> {
        self.active_panel.clone()?.downcast().ok()
    }

    fn finish_is_busy(&self, cx: &App, wait_for_login: bool) -> bool {
        unlock_page::authentication_pending(cx)
            || self.import_is_committing(cx)
            || self.active_form().is_some_and(|form| form.read(cx).is_saving())
            || self.main_page.as_ref().is_some_and(|page| {
                let page = page.read(cx);
                page.is_saving_list_change() || (wait_for_login && page.is_logging_in())
            })
    }

    fn has_unsaved_panel(&self, cx: &App) -> bool {
        if self.active_form().is_some_and(|form| form.read(cx).is_dirty()) {
            return true;
        }
        #[cfg(windows)]
        if let Some(panel) = &self.active_panel {
            if let Ok(settings) = panel.clone().downcast::<settings_page::SettingsPage>() {
                return settings.read(cx).has_unsaved_urls(cx);
            }
            if let Ok(about) = panel.clone().downcast::<AboutPanel>() {
                return about.read(cx).has_unsaved_update_source(cx);
            }
        }
        false
    }

    fn open_legacy_import(
        &mut self,
        source: ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(main) = self.main_page.as_ref() else {
            return;
        };
        let main = main.downgrade();
        let app = cx.entity().downgrade();
        let page = cx.new(|cx| sap_import::SapImportPage::new_legacy(main, app, source, window, cx));
        let title = if source == ImportSource::Bat {
            t("导入 BAT 脚本")
        } else {
            t("导入个人备份")
        };
        self.open_panel(title, "legacy-import", page.into(), window, cx);
    }

    fn set_mode(&mut self, mode: ViewMode, window: &mut Window, cx: &mut Context<Self>) {
        let store = AppState::global(cx).store.clone();
        let Some(main) = self.main_page.as_ref() else { return };
        if (mode == ViewMode::QuickLogin) == self.quick_workspace.is_some() {
            return;
        }
        let workspace = if mode == ViewMode::QuickLogin {
            match quick_login::QuickLogin::workspace(main.downgrade(), window, cx) {
                Ok(view) => Some(view),
                Err(error) => {
                    quick_login::show_open_error(window, cx, error);
                    return;
                }
            }
        } else {
            None
        };
        if let Err(error) = sap_backend::commands::settings::update_settings(&store, |settings| {
            settings.view_mode = mode;
        }) {
            show_operation_error(
                window,
                cx,
                t("切换模式失败"),
                error.to_string(),
                t("请检查数据目录后重试。"),
            );
            return;
        }
        self.quick_workspace = workspace;
        self.workspace_visible = false;
        quick_login::close_popup(cx);
        cx.notify();
    }

    fn workspace_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let app = cx.entity().downgrade();
        Button::new("workspace-more")
            .debug_selector(|| "workspace-more".into())
            .small()
            .ghost()
            .label("⋯")
            .tooltip(t("更多操作"))
            .dropdown_menu(move |menu, window, cx| {
                let height = (window.viewport_size().height - px(65.)).max(px(75.));
                let add = app.clone();
                let backup = app.clone();
                let menu = menu.max_h(height).scrollable(true)
                    .submenu(t("添加连接"), window, cx, move |menu, _, _| {
                        let menu = menu
                            .item(app_item(&add, t("手动添加"), |app, window, cx| {
                                app.open_credential_inplace(None, window, cx)
                            }))
                            .item(app_item(&add, t("从本机 SAP GUI 获取"), |app, window, cx| {
                                app.open_sap_import(&ImportFromSap, window, cx)
                            }))
                            .item(PopupMenuItem::new(t("导入连接配置"))
                                .on_click(|_, window, cx| sapconfig_page::pick_and_open(window, cx)));
                        #[cfg(windows)]
                        let menu = menu.item(PopupMenuItem::new(t("导入快捷方式"))
                            .on_click(|_, window, cx| import_windows_shortcut(window, cx)));
                        menu.item(app_item(&add, t("导入 BAT 脚本"), |app, window, cx| {
                            app.open_legacy_import(ImportSource::Bat, window, cx)
                        }))
                    })
                    .submenu(t("备份与恢复"), window, cx, move |menu, _, _| {
                        menu.item(app_item(&backup, t("导入个人备份"), |app, window, cx| {
                            app.open_legacy_import(ImportSource::Backup, window, cx)
                        }))
                        .item(app_item(&backup, t("导出凭据"), |app, window, cx| {
                            app.open_export(&ExportCredentials, window, cx)
                        }))
                    });
                let menu = if FEATURE_SCRIPT_LIBRARY {
                    menu.item(app_item(&app, t("脚本库"), |app, window, cx| {
                        app.open_script_library(&OpenScriptLibrary, window, cx)
                    }))
                } else {
                    menu
                };
                menu.separator()
                    .item(app_item(&app, t("关于"), |app, window, cx| {
                        app.show_about(&ShowAbout, window, cx)
                    }))
                    .item(app_item(&app, t("锁定 (Ctrl+L)"), |app, window, cx| {
                        app.request_lock(window, cx)
                    }))
                    .item(
                        PopupMenuItem::new(t("退出"))
                            .on_click(|_, window, cx| crate::exit_window(window, cx)),
                    )
            })
    }
}

#[cfg(windows)]
pub(crate) fn wake_quick_login(window: &mut Window, cx: &mut App) {
    let app = AppState::global(cx).weak_app.as_ref().and_then(WeakEntity::upgrade);
    if let Some(app) = app {
        app.update(cx, |app, cx| {
            if app.main_page.is_none() || (app.active_panel.is_none() && app.quick_workspace.is_some()) {
                crate::native_integration::show_main_window(window);
            }
            app.open_quick_login(&OpenQuickLogin, window, cx);
        });
    } else {
        crate::native_integration::show_main_window(window);
    }
}

pub(super) fn request_discovery(window: &mut Window, cx: &mut App) {
    if let Some(app) = AppState::global(cx)
        .weak_app
        .as_ref()
        .and_then(WeakEntity::upgrade)
    {
        app.update(cx, |app, cx| {
            app.open_sap_import(&ImportFromSap, window, cx)
        });
    }
}

fn app_item(
    app: &WeakEntity<SapApp>,
    title: &'static str,
    action: impl Fn(&mut SapApp, &mut Window, &mut Context<SapApp>) + 'static,
) -> PopupMenuItem {
    let app = app.clone();
    PopupMenuItem::new(title).on_click(move |_, window, cx| {
        if let Some(app) = app.upgrade() {
            app.update(cx, |app, cx| action(app, window, cx));
        }
    })
}

pub(crate) fn can_close_window(window: &mut Window, cx: &mut App) -> bool {
    can_finish_window(window, cx, false)
}

pub(crate) enum WindowFinish {
    Ready,
    Busy,
    Unsaved(Entity<SapApp>),
}

#[cfg(windows)]
pub(crate) fn window_finish_state(cx: &App) -> WindowFinish {
    window_finish_state_for(cx, true)
}

fn window_finish_state_for(cx: &App, wait_for_login: bool) -> WindowFinish {
    let Some(app) = AppState::global(cx)
        .weak_app
        .as_ref()
        .and_then(WeakEntity::upgrade)
    else {
        return WindowFinish::Ready;
    };
    if app.read(cx).finish_is_busy(cx, wait_for_login) {
        WindowFinish::Busy
    } else if app.read(cx).has_unsaved_panel(cx) {
        WindowFinish::Unsaved(app)
    } else {
        WindowFinish::Ready
    }
}

pub(crate) fn can_finish_window(window: &mut Window, cx: &mut App, exiting: bool) -> bool {
    let app = match window_finish_state_for(cx, exiting) {
        WindowFinish::Ready => return true,
        WindowFinish::Busy => return false,
        WindowFinish::Unsaved(app) => app,
    };
    if window.has_active_dialog(cx) {
        return false;
    }
    credential_form::CredentialForm::confirm_discard(window, cx, move |window, cx| {
        app.update(cx, |app, cx| app.close_panel_impl(cx));
        if exiting {
            crate::finish_window_exit(window, cx);
        } else {
            crate::finish_window_close(window, cx);
        }
    });
    false
}

#[cfg(windows)]
pub(crate) fn confirm_upgrade_exit(
    app: Entity<SapApp>,
    window: &mut Window,
    cx: &mut App,
    request_is_pending: impl Fn() -> bool + 'static,
    on_keep: impl Fn(&mut Window, &mut App) + 'static,
) {
    credential_form::CredentialForm::confirm_discard_with_message(
        window,
        cx,
        t("退出以继续安装？"),
        t("有未保存的修改。继续编辑会中止本次安装，放弃修改将退出程序。"),
        t("放弃修改并退出"),
        on_keep,
        move |window, cx| {
            // 安装器可能已取消或超时，不能再丢弃用户输入。
            if request_is_pending() {
                app.update(cx, |app, cx| app.close_panel_impl(cx));
                crate::finish_window_exit(window, cx);
            }
        },
    );
}

impl Focusable for SapApp {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SapApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 弹窗 / 通知 / tooltip / 触摸选择浮层自 gpui-kit v0.7.0 起由 component 侧的
        // WindowState 插件在 Root 内统一渲染（component::init 自动注册，gpui_kit::init
        // 已转发），不再需要应用层手动 render_dialog_layer / render_notification_layer

        use crate::window_state::{self, WindowLayout};
        let layout = match self.main_page.as_ref() {
            None => WindowLayout::Locked,
            Some(_) if self.active_panel.is_some() => WindowLayout::Panel,
            Some(_) => match self.quick_workspace.as_ref() {
                Some(view) => WindowLayout::QuickLogin { visible: view.read(cx).connection_count() },
                None => WindowLayout::Full,
            },
        };
        window_state::update_layout(layout, window, cx);

        // 返回连接列表时恢复键盘导航。
        let workspace_visible = self.active_panel.is_none() && self.main_page.is_some();
        if workspace_visible && !self.workspace_visible {
            let focus = self.quick_workspace.as_ref().map(|view| view.read(cx).search_focus(cx))
                .or_else(|| self.main_page.as_ref().map(|page| page.focus_handle(cx)));
            if let Some(focus) = focus {
                window.defer(cx, move |window, cx| {
                    if !window.has_active_dialog(cx) {
                        focus.focus(window, cx);
                    }
                });
            }
        }
        self.workspace_visible = workspace_visible;

        let root = h_flex()
            .id("sap-app")
            .absolute()
            .inset_0()
            .items_stretch()
            .track_focus(&self.focus_handle)
            // 面板中的 Ctrl+F 与 Ctrl+K 共用快速登录弹窗。
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.active_panel.is_some() {
                    this.request_close_panel(window, cx);
                } else if event.keystroke.modifiers.control
                    && (event.keystroke.key == "k"
                        || (event.keystroke.key == "f"
                            && (this.active_panel.is_some() || this.quick_workspace.is_some())))
                {
                    cx.stop_propagation();
                    this.open_quick_login(&OpenQuickLogin, window, cx);
                } else if event.keystroke.modifiers.control && event.keystroke.key == "l"
                    && this.quick_workspace.is_some() && this.active_panel.is_none()
                {
                    cx.stop_propagation();
                    this.request_lock(window, cx);
                } else {
                    this.type_to_search(event, window, cx);
                }
            }))
            .on_action(cx.listener(Self::open_settings))
            .on_action(cx.listener(Self::open_sap_import))
            .on_action(cx.listener(Self::open_export))
            .on_action(cx.listener(Self::lock_app_action))
            .on_action(cx.listener(Self::show_about))
            .on_action(cx.listener(Self::open_quick_login))
            .on_action(cx.listener(Self::open_script_library))
            .bg(cx.theme().popover);

        if let Some(page) = self.main_page.clone() {
            let view = self.active_panel.clone()
                .or_else(|| self.quick_workspace.clone().map(Into::into))
                .unwrap_or_else(|| page.into());
            root.child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_title_bar(window, cx, self.panel_title.clone()))
                    .child(div().flex_1().min_h_0().min_w_0().relative().child(view)),
            )
            .into_any_element()
        } else {
            // 锁定：精简标题栏（无应用名/锁定/置顶）+ 解锁页占满剩余空间
            //
            // 整体绘制在高优先级 deferred 层（300 > gpui-kit tooltip 浮层的 200）：
            // tooltip 浮层挂在 Root 顶层且无公开的清除 API，悬停元素触发 tooltip
            // 后若在按 Ctrl+L 时被卸载，浮层会残留在锁定页上方持续显示
            // （上游修复 PR #2659 已被放弃，暂无库层
            // 修复）。这里用更高绘制优先级的锁定层盖住残留浮层；解锁回主界面
            // 后悬停机制自动恢复，无需额外处理。
            // 背景垫同色不透明底：Mica 模式下页面背景带 alpha，盖不住不透明的
            // tooltip 胶囊本体，必须先垫一块去掉 alpha 的同色纯色底。
            let mut opaque_bg = cx.theme().background;
            opaque_bg.a = 1.0;
            let locked = div().absolute().inset_0().bg(opaque_bg).child(
                root.child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .child(self.render_title_bar(window, cx, None))
                        .child(
                            div()
                                .flex_1()
                                .min_h_0()
                                .min_w_0()
                                .relative()
                                .child(self.unlock_page.clone()),
                        ),
                ),
            );
            // 通知层由 kit 插件统一渲染（v0.7.0）；锁定页整体绘制在 priority 300
            // 的 deferred 层（高于通知/提示浮层），锁定前发出的 toast（如「已发起
            // SAP 登录」）不会残留在锁定页——v1.4.0 的安全边界语义保持
            if window.has_active_dialog(cx) {
                locked.into_any_element()
            } else {
                gpui::deferred(locked).with_priority(300).into_any_element()
            }
        }
    }
}

/// 导入来源（导入面板三选一：SAP 配置 / JSON 备份 / BAT 脚本）
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ImportSource {
    /// SAP 配置导入（本机 Landscape 表格页）
    SapConfig,
    /// JSON 备份文件（明文 JSON，包含所有凭据密码，切勿外发）
    Backup,
    /// sapshcut BAT 脚本（批量录入）
    Bat,
}
/// 应用主题（供设置页调用）：写入存储并切换。
pub fn apply_theme_and_save(theme: &str, window: &mut Window, cx: &mut App) {
    let store = AppState::global(cx).store.clone();
    if let Err(e) = sap_backend::commands::settings::update_settings(&store, |settings| {
        settings.theme = theme.to_string();
    }) {
        log::warn!("保存主题设置失败：{e}");
        window.push_notification(tf("保存主题设置失败：{e}", &[&e.to_string()]), cx);
        return;
    }
    crate::state::apply_theme(theme, Some(window), cx);
}

/// UI 冒烟测试（健康度整改 Step C）。
///
/// 故意不用 `#[gpui::test]` 宏：该宏展开在本工具链上会触发 rustc
/// STATUS_STACK_OVERFLOW（2026-11-03 已用最小用例隔离定位），改为手动
/// 构造 `TestAppContext::build(TestDispatcher::new(seed), None)`（两者均
/// 为 pub，已对照 gpui-pre 0.3.9 源码核实）。因此本模块不 glob 导入
/// gpui_kit（test-support 下其 `test` 宏会遮蔽内建 `#[test]`）。
#[cfg(test)]
mod smoke_tests {
    use super::SapApp;
    use crate::state::AppState;
    use gpui_kit::AppContext as _;

    /// 冒烟链路：init → AppState → 建窗 → 渲染一帧根视图。
    /// 首次启动（无 store.json）应走「设置主密码」引导页且不 panic。
    #[test]
    fn smoke_app_root_renders_setup_page() {
        let mut cx = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        // 参照 kit 官方测试范式（base/src/button.rs）：add_window_view +
        // window.draw() 强制走一帧完整 layout/prepaint/paint。
        // 注意闭包签名与 main.rs 的 open_window 不同：这里收到 Context<V>
        // 且需直接返回 V（Root 本体），而非 Entity。
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|cx| SapApp::new(window, cx));
            gpui_kit::component::Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn quick_login_switches_between_workspace_and_temporary_window() {
        use gpui_kit::{Focusable as _, Modifiers};
        use gpui_kit::component::WindowExt as _;
        use sap_backend::models::Credential;

        let mut cx = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            let mut store = AppState::global(cx).store.lock();
            store.settings.view_mode = super::ViewMode::Full;
            store.settings.hidden_in_simple.clear();
            store.credentials = vec![Credential {
                id: "workspace-fixture".into(),
                connection_id: "DEMO".into(),
                display_name: Some("财务".into()),
                client: "100".into(),
                username: "DEMO_USER".into(),
                language: "ZH".into(),
                snc_enabled: true,
                snc_sso: true,
                ..Default::default()
            }];
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(super::MasterSecret::new("sample".into()), window, cx);
            });
            gpui_kit::component::Root::new(app, window, cx)
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let quick_login = cx.debug_bounds("title-quick-login").unwrap().center();
        cx.simulate_click(quick_login, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("quick-login-connection").is_some());
        assert!(cx.debug_bounds("title-quick-login").is_none());

        let (app, page, quick) = cx.update(|window, cx| {
            let app = AppState::global(cx).weak_app.as_ref().unwrap().upgrade().unwrap();
            let page = app.read(cx).main_page.clone().unwrap();
            let quick = app.read(cx).quick_workspace.clone().unwrap();
            assert!(quick.read(cx).search_focus(cx).is_focused(window));
            app.read(cx).focus_handle(cx).focus(window, cx);
            (app, page, quick)
        });
        cx.simulate_keystrokes("ctrl-k");
        cx.update(|window, cx| {
            assert!(quick.read(cx).search_focus(cx).is_focused(window));
            assert!(!super::quick_login::popup_is_open(cx));
            // Enter on a search match must use the workspace's login behavior.
            quick.update(cx, |quick, cx| quick.test_search("财务", window, cx));
            page.update(cx, |page, _| page.simulated_launch = Some(Ok(())));
        });
        cx.simulate_keystrokes("enter");
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert_eq!(app.read(cx).quick_workspace.as_ref(), Some(&quick));
            assert!(!window.has_active_dialog(cx));
            assert!(page.read(cx).simulated_launch.is_none());
            assert!(quick.read(cx).test_idle_with_search("财务", cx));
            window.draw(cx).clear(cx);
        });
        let manage = cx.debug_bounds("title-manage-connections").unwrap().center();
        cx.simulate_click(manage, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        assert!(cx.debug_bounds("full-connection-row").is_some());
        cx.simulate_keystrokes("ctrl-k");
        cx.update(|_, cx| {
            assert!(app.read(cx).quick_workspace.is_none());
            assert!(super::quick_login::popup_is_open(cx));
            super::quick_login::close_popup(cx);
        });
    }

    #[test]
    fn smoke_connection_list_and_editor_render() {
        let mut cx = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            let mut store = AppState::global(cx).store.lock();
            store.settings.default_group.clear();
            store.settings.view_mode = super::ViewMode::QuickLogin;
            for (id, name) in [("division-a", "A 事业部"), ("division-b", "B 事业部")] {
                store.groups.push(sap_backend::models::Group {
                    id: id.into(), group_name: name.into(), entries: vec![], is_system: false,
                    is_default: false, archived: false, created_at: chrono::Utc::now(), updated_at: chrono::Utc::now(),
                });
            }
            store.credentials = vec![sap_backend::models::Credential {
                id: "sample-connection".into(),
                display_name: Some("示例 SAP 开发系统 · 用于验证长连接名在窄窗口下的布局".into()),
                connection_id: "DEMO DEV".into(),
                system_id: "ABC".into(),
                client: "030".into(),
                username: "DEMO_USER".into(),
                environment: "development".into(),
                group_id: Some("division-a".into()),
                language: "ZH".into(),
                ..Default::default()
            }];
        });
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(super::MasterSecret::new("sample".to_owned()), window, cx);
            });
            gpui_kit::component::Root::new(app, window, cx)
        });
        let initial = cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            window.viewport_size()
        });
        // GPUI 仅在调试构建中记录选择器的布局边界。
        #[cfg(debug_assertions)]
        {
            let simple = cx
                .debug_bounds("quick-login-connection")
                .expect("quick login row painted");
            assert!(simple.size.width >= initial.width - gpui_kit::px(40.));
        }

        cx.update(|window, cx| {
            let app = AppState::global(cx).weak_app.as_ref().unwrap().upgrade().unwrap();
            app.update(cx, |app, cx| {
                app.quick_workspace = None;
                app.workspace_visible = false;
                cx.notify();
            });
            let page = AppState::global(cx)
                .main_page
                .as_ref()
                .and_then(|page| page.upgrade())
                .unwrap();
            page.update(cx, |page, cx| page.refresh(cx));
            window.draw(cx).clear(cx);
            assert_eq!(window.viewport_size(), initial);
        });
        #[cfg(debug_assertions)]
        {
            let full = cx
                .debug_bounds("full-connection-row")
                .expect("full row painted");
            let sidebar_width = if initial.width >= gpui_kit::px(super::main_page::SIDEBAR_AT) {
                cx.debug_bounds("connections-sidebar").expect("sidebar painted").size.width
            } else {
                gpui_kit::px(0.)
            };
            assert!(full.size.width >= initial.width - sidebar_width - gpui_kit::px(40.));
        }

        cx.update(|window, cx| {
            super::open_credential_panel(Some("sample-connection".into()), window, cx);
            window.draw(cx).clear(cx);
            assert_eq!(window.viewport_size(), initial);
        });

        #[cfg(debug_assertions)]
        {
            use gpui_kit::{px, size};
            cx.update(|_, cx| {
                let app = AppState::global(cx).weak_app.as_ref().unwrap().upgrade().unwrap();
                app.update(cx, |app, cx| app.close_panel_impl(cx));
            });
            for width in [430., 610., 799., 800., 880., 900.] {
                cx.simulate_resize(size(px(width), px(520.)));
                cx.update(|window, cx| window.draw(cx).clear(cx));
                let row = cx.debug_bounds("full-connection-row").expect("full row painted");
                let actions = cx.debug_bounds("full-connection-actions").expect("actions painted");
                let sidebar = cx.debug_bounds("connections-sidebar");
                let quick_login = cx.debug_bounds("title-quick-login").expect("quick login painted");
                let more = cx.debug_bounds("workspace-more").expect("workspace menu painted");
                assert!(quick_login.left() >= px(0.));
                assert!(quick_login.right() <= more.left());
                assert_eq!(sidebar.is_some(), width >= super::main_page::SIDEBAR_AT);
                if let Some(sidebar) = sidebar {
                    assert_eq!(sidebar.size.width, px(super::main_page::SIDEBAR_WIDTH));
                    assert!(row.left() >= sidebar.right());
                }
                let environment = cx.debug_bounds("full-connection-environment");
                assert_eq!(environment.is_some(), width >= 610.);
                if let Some(environment) = environment {
                    let header = cx.debug_bounds("environment-header").unwrap();
                    assert!((environment.left() - header.left()).abs() <= px(2.));
                    assert!(environment.right() <= actions.left());
                }
                assert!(actions.left() > row.left());
                assert!(actions.right() <= row.right());
                assert!(actions.right() < px(width));
            }
            let all = cx.debug_bounds("sidebar-all").unwrap();
            let heading = cx.debug_bounds("business-groups-heading").unwrap();
            let a = cx.debug_bounds("sidebar-division-a").unwrap();
            assert!(heading.bottom() <= all.top());
            assert!(all.bottom() <= a.top());
            assert!(cx.debug_bounds("group-section-division-a").is_none());
            let header = cx.debug_bounds("connection-table-header").unwrap();
            let row = cx.debug_bounds("full-connection-row").unwrap();
            assert_eq!(header.size.width, row.size.width);
            assert!(cx.debug_bounds("connection-group-cell").is_some());
            for selector in ["environment-filter-production", "environment-filter-test",
                "environment-filter-development", "environment-filter-configuration", "environment-filter-uncategorized"] {
                let tag = cx.debug_bounds(selector).unwrap();
                assert!(tag.size.width > px(8.) && tag.size.height > px(8.));
            }
            for (key, visible) in [
                ("sidebar-favorites", false),
                ("sidebar-all", true),
                ("environment-filter-production", false),
                ("sidebar-division-a", false),
                ("sidebar-division-b", false),
                ("environment-filter-all", false),
                ("sidebar-division-a", true),
            ] {
                let position = cx.debug_bounds(key).unwrap().center();
                cx.simulate_click(position, gpui_kit::Modifiers::default());
                cx.update(|window, cx| window.draw(cx).clear(cx));
                assert_eq!(cx.debug_bounds("full-connection-row").is_some(), visible, "{key}");
            }
            // 模拟首次拖动和目标在按下后归档，验证弹窗反馈以及归属未变化。
            let grip = cx.debug_bounds("connection-drag-handle").unwrap().center();
            let target = cx.debug_bounds("sidebar-division-b").unwrap().center();
            let left = gpui_kit::MouseButton::Left;
            let mods = gpui_kit::Modifiers::default();
            cx.simulate_mouse_move(grip, None, mods);
            cx.simulate_mouse_down(grip, left, mods);
            cx.simulate_mouse_move(gpui_kit::point(grip.x + px(12.), grip.y), left, mods);
            cx.update(|window, cx| {
                assert!(cx.has_active_drag());
                window.draw(cx).clear(cx);
            });
            cx.simulate_mouse_move(target, left, mods);
            cx.update(|window, cx| {
                let mut store = AppState::global(cx).store.lock();
                store.groups.iter_mut().find(|group| group.id == "division-b").unwrap().archived = true;
                drop(store);
                window.draw(cx).clear(cx);
            });
            cx.simulate_mouse_up(target, left, mods);
            cx.run_until_parked();
            cx.update(|window, cx| {
                use gpui_kit::component::WindowExt as _;
                assert!(window.has_active_dialog(cx));
                window.close_dialog(cx);
                let store = AppState::global(cx).store.clone();
                let mut store = store.lock();
                assert_eq!(store.credentials[0].group_id.as_deref(), Some("division-a"));
                store.groups.iter_mut().find(|group| group.id == "division-b").unwrap().archived = false;
                drop(store);
                let page = AppState::global(cx).main_page.as_ref().unwrap().upgrade().unwrap();
                page.update(cx, |page, cx| page.refresh(cx));
            });
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let grip = cx.debug_bounds("group-reorder-division-a").unwrap().center();
            let target = cx.debug_bounds("sidebar-division-b").unwrap().center();
            cx.simulate_mouse_move(grip, None, mods);
            cx.simulate_mouse_down(grip, left, mods);
            cx.simulate_mouse_move(gpui_kit::point(grip.x - px(12.), grip.y), left, mods);
            cx.update(|window, cx| {
                assert!(cx.has_active_drag());
                window.draw(cx).clear(cx);
            });
            cx.simulate_mouse_move(target, left, mods);
            cx.update(|window, cx| {
                AppState::global(cx).store.lock().groups.iter_mut()
                    .find(|g| g.id == "division-b").unwrap().archived = true;
                window.draw(cx).clear(cx);
            });
            cx.simulate_mouse_up(target, left, mods);
            cx.run_until_parked();
            cx.update(|window, cx| {
                use gpui_kit::component::WindowExt as _;
                assert!(window.has_active_dialog(cx));
                window.close_dialog(cx);
                AppState::global(cx).store.lock().groups.iter_mut()
                    .find(|g| g.id == "division-b").unwrap().archived = false;
                let page = AppState::global(cx).main_page.as_ref().unwrap().upgrade().unwrap();
                page.update(cx, |page, cx| page.refresh(cx));
            });
            cx.simulate_resize(size(px(430.), px(520.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let toggle = cx.debug_bounds("toggle-group-sidebar").unwrap().center();
            cx.simulate_click(toggle, gpui_kit::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            let group = cx.debug_bounds("sidebar-division-b").unwrap().center();
            cx.simulate_click(group, gpui_kit::Modifiers::default());
            cx.update(|window, cx| window.draw(cx).clear(cx));
            assert!(cx.debug_bounds("connections-sidebar").is_none());
            assert!(cx.debug_bounds("full-connection-row").is_none());
        }
    }

    #[cfg(debug_assertions)]
    #[test]
    fn sidebar_group_menus_save_with_enter_and_keep_drag_reordering() {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::{Modifiers, MouseButton, point, px, size};

        let mut cx = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            let mut store = AppState::global(cx).store.lock();
            store.credentials.clear();
            store.groups.clear();
            store.settings.view_mode = super::ViewMode::Full;
            store.settings.default_group.clear();
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(super::MasterSecret::new("sample".to_owned()), window, cx);
            });
            gpui_kit::component::Root::new(app, window, cx)
        });
        cx.simulate_resize(size(px(430.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let mods = Modifiers::default();
        let toggle = cx.debug_bounds("toggle-group-sidebar").unwrap().center();
        cx.simulate_click(toggle, mods);
        cx.update(|window, cx| window.draw(cx).clear(cx));

        let all = cx.debug_bounds("sidebar-all").unwrap().center();
        cx.simulate_mouse_move(all, None, mods);
        cx.simulate_mouse_down(all, MouseButton::Right, mods);
        cx.simulate_mouse_up(all, MouseButton::Right, mods);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down enter");
        cx.update(|window, cx| {
            assert!(window.has_active_dialog(cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            assert!(AppState::global(cx).store.lock().groups.is_empty());
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            assert!(window.has_active_dialog(cx), "validation must keep the editor open");
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("d i v a enter");
        let first_id = cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            let store = AppState::global(cx).store.lock();
            assert_eq!(store.groups.len(), 1);
            assert_eq!(store.groups[0].group_name, "diva");
            store.groups[0].id.clone()
        });

        cx.simulate_resize(size(px(900.), px(520.)));
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let first_row = Box::leak(format!("sidebar-{first_id}").into_boxed_str());
        let first = cx.debug_bounds(first_row).unwrap().center();
        cx.simulate_mouse_move(first, None, mods);
        cx.simulate_mouse_down(first, MouseButton::Right, mods);
        cx.simulate_mouse_up(first, MouseButton::Right, mods);
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("down enter");
        cx.update(|window, cx| {
            assert!(window.has_active_dialog(cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("s a l e s enter");
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            assert_eq!(AppState::global(cx).store.lock().groups[0].group_name, "sales");
            window.draw(cx).clear(cx);
        });

        let create = cx.debug_bounds("sidebar-new-group").unwrap().center();
        cx.simulate_click(create, mods);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_keystrokes("d i v b enter");
        let second_id = cx.update(|window, cx| {
            let store = AppState::global(cx).store.lock();
            assert_eq!(store.groups[1].group_name, "divb");
            let id = store.groups[1].id.clone();
            drop(store);
            window.draw(cx).clear(cx);
            id
        });
        let first_grip = Box::leak(format!("group-reorder-{first_id}").into_boxed_str());
        let second_row = Box::leak(format!("sidebar-{second_id}").into_boxed_str());
        let grip = cx.debug_bounds(first_grip).unwrap().center();
        let second = cx.debug_bounds(second_row).unwrap();
        let below_center = point(second.center().x, second.bottom() - px(5.));
        let left = MouseButton::Left;
        cx.simulate_mouse_move(grip, None, mods);
        cx.simulate_mouse_down(grip, left, mods);
        cx.simulate_mouse_move(point(grip.x - px(12.), grip.y), left, mods);
        cx.update(|window, cx| {
            assert!(cx.has_active_drag());
            window.draw(cx).clear(cx);
        });
        cx.simulate_mouse_move(below_center, left, mods);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.simulate_mouse_up(below_center, left, mods);
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!window.has_active_dialog(cx));
            let store = AppState::global(cx).store.lock();
            assert_eq!(store.groups[0].id, second_id);
            assert_eq!(store.groups[1].id, first_id);
        });
    }

    /// 测试用空视图：仅用于给 active_panel 造一个真实存在的面板。
    struct EmptyTestView;

    impl gpui_kit::Render for EmptyTestView {
        fn render(
            &mut self,
            _window: &mut gpui_kit::Window,
            _cx: &mut gpui_kit::Context<Self>,
        ) -> impl gpui_kit::IntoElement {
            gpui_kit::div()
        }
    }

    /// 回归 v4 Must #4：锁定必须一次清空面板与全局引用，
    /// 否则主密码副本驻留整个锁定期，解锁后还会复现锁定前的旧面板。
    #[test]
    fn lock_clears_panel_state() {
        let mut cx = gpui_kit::TestAppContext::build(gpui_kit::TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                // v5 Should #12：旧版测试只预置并断言 4 个面板字段，删掉
                // `AppState::global_mut(cx).main_page = None` 整行测试仍全绿。
                // 现在把全局引用与主密码副本一并预置并断言。
                let page = cx.new(|cx| {
                    super::main_page::MainPage::new(
                        super::MasterSecret::new(String::new()),
                        window,
                        cx,
                    )
                });
                app.main_page = Some(page.clone());
                AppState::global_mut(cx).main_page = Some(page.downgrade());
                app.master_password = Some(secrecy::SecretBox::new("secret".into()));
                app.active_panel = Some(cx.new(|_| EmptyTestView).into());
                app.panel_title = Some("编辑凭据".to_string());
                app.panel_kind = Some("add");
                app.lock(window, cx);
                assert!(app.active_panel.is_none(), "锁定未清 active_panel");
                assert!(app.panel_title.is_none(), "锁定未清 panel_title");
                assert!(app.panel_kind.is_none(), "锁定未清 panel_kind");
                assert!(app.search_input.is_none(), "锁定未清 search_input");
                assert!(app.main_page.is_none(), "锁定未清 main_page 实体");
                assert!(app.master_password.is_none(), "锁定未清主密码副本");
                assert!(
                    AppState::global(cx).main_page.is_none(),
                    "锁定未清 AppState.main_page 全局引用"
                );
            });
            gpui_kit::component::Root::new(app, window, cx)
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
    }
}
