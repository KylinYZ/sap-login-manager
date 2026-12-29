//! 设置弹窗：外观 / 安全 / 登录 / 列表 / 窗口
//!
//! 对应 Tauri 版 SettingsModal.tsx：
//! - 修改即时保存（与 Tauri 版一致）
//! - 修改主密码：旧密码验证 + 新密码确认（所有凭据重新加密）

use super::i18n::{t, tf};
use super::tokens::{TS_BASE, TS_LG, TS_MD};
use super::unlock_page::AuthenticationJob;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sap_backend::commands::{auth, settings as settings_cmd, CommandError};
use sap_backend::models::AppSettings;

use crate::state::{self, AppState};

/// 分组标题采用与主界面标题相同的字号。
fn group_title(
    icon: IconName,
    title: &str,
    cx: &Context<SettingsPage>,
) -> impl IntoElement + use<> {
    h_flex()
        .items_center()
        .gap(px(7.))
        .pl_1()
        .pt(px(6.))
        .text_size(px(TS_LG))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(cx.theme().foreground)
        .child(Icon::new(icon).size_4().text_color(cx.theme().primary))
        .child(title.to_string())
}

/// 设置卡片容器（Tauri set-card 风格）：次级背景 + 边框 + 圆角，行间自动分隔线
fn card(rows: Vec<AnyElement>, cx: &Context<SettingsPage>) -> impl IntoElement + use<> {
    v_flex()
        .flex_none()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .rounded(cx.theme().radius_lg)
        .children(rows.into_iter().enumerate().map(|(ix, row)| {
            div()
                .when(ix > 0, |this| {
                    this.border_t_1().border_color(cx.theme().border)
                })
                .child(row)
        }))
}

/// 行左侧：标签 + 可选描述
fn row_label(
    label: &str,
    desc: Option<&str>,
    cx: &App,
) -> impl IntoElement + use<> {
    v_flex()
        .min_w_0()
        .flex_1()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(TS_MD))
                .text_color(cx.theme().foreground)
                .child(label.to_string()),
        )
        .when_some(desc.map(|s| s.to_string()), |this, d| {
            this.child(
                div()
                    .whitespace_normal()
                    .text_size(px(TS_BASE))
                    .text_color(super::tokens::text_secondary(cx))
                    .debug_selector(|| "settings-description".into())
                    .child(d),
            )
        })
}

/// 开关行：左标签 + 右 Switch
fn toggle_row(
    id: &'static str,
    label: &str,
    desc: Option<&str>,
    checked: bool,
    cx: &Context<SettingsPage>,
    on_toggle: impl Fn(&mut SettingsPage, &mut Window, &mut Context<SettingsPage>) + 'static,
) -> AnyElement {
    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(14.))
        .py(px(11.))
        .child(row_label(label, desc, cx))
        .child(Switch::new(id).checked(checked).on_click(cx.listener(
            move |this, _, window, cx| {
                on_toggle(this, window, cx);
            },
        )))
        .into_any_element()
}

/// 单选下拉行：左标签 + 右下拉按钮（Tauri set-row 风格）
#[allow(clippy::too_many_arguments)] // 纯渲染组装函数，value/label 分离后参数略多但语义清晰
fn choice_row(
    id: &'static str,
    label: &str,
    desc: Option<&str>,
    current_value: String,
    current_label: String,
    options: Vec<(String, String)>,
    cx: &Context<SettingsPage>,
    on_pick: impl Fn(&mut SettingsPage, String, &mut Window, &mut Context<SettingsPage>)
        + Clone
        + 'static,
) -> AnyElement {
    // 选中态按 value 匹配（label 受翻译影响不可作键：翻译改动即静默错勾）
    let active_value = Some(current_value);
    let weak = cx.entity().downgrade();
    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .px(px(14.))
        .py(px(11.))
        .child(row_label(label, desc, cx))
        .child(
            Button::new(id)
                .secondary()
                .large()
                .icon(IconName::ChevronDown)
                .label(current_label)
                .dropdown_menu(move |menu, _, _| {
                    let mut menu = menu;
                    for (value, text) in &options {
                        let value = value.clone();
                        let text = text.clone();
                        let checked = Some(&value) == active_value.as_ref();
                        let weak = weak.clone();
                        let on_pick = on_pick.clone();
                        menu = menu.item(PopupMenuItem::new(text).checked(checked).on_click(
                            move |_, window, cx| {
                                if let Some(page) = weak.upgrade() {
                                    let value = value.clone();
                                    let on_pick = on_pick.clone();
                                    page.update(cx, |this, cx| {
                                        on_pick(this, value, window, cx);
                                    });
                                }
                            },
                        ));
                    }
                    menu
                })
                .anchor(Anchor::BottomRight),
        )
        .into_any_element()
}

#[cfg(windows)]
fn wake_hotkey_row(settings: &AppSettings, cx: &Context<SettingsPage>) -> AnyElement {
    let native = AppState::global(cx).native.as_ref();
    let status = match (settings.wake_hotkey.as_deref(), native) {
        (_, None) => t("当前不可用"),
        (None, _) => t("已关闭"),
        (Some(key), Some(native)) if native.active_wake_hotkey().is_some() => key,
        (Some(_), _) => t("未生效"),
    };
    let initial = settings.wake_hotkey.clone();
    h_flex()
        .items_center()
        .gap_2()
        .px(px(14.))
        .py(px(11.))
        .child(row_label(
            t("全局唤起快捷键"),
            Some(t("从其他应用打开快速登录列表，双击连接即可登录。")),
            cx,
        ))
        .child(div().text_size(px(TS_MD)).child(status.to_string()))
        .child(
            Button::new("set-wake-hotkey")
                .outline()
                .large()
                .label(t("修改…"))
                .disabled(native.is_none())
                .on_click(cx.listener(move |_, _, window, cx| {
                    let page = cx.entity().downgrade();
                    open_wake_hotkey_dialog(initial.clone(), window, cx, move |value, cx| {
                        crate::native_integration::save_wake_hotkey(cx, value)?;
                        if let Some(page) = page.upgrade() {
                            page.update(cx, |_, cx| cx.notify());
                        }
                        Ok(())
                    });
                })),
        )
        .into_any_element()
}

#[cfg(windows)]
fn open_wake_hotkey_dialog(
    initial: Option<String>,
    window: &mut Window,
    cx: &mut App,
    save_shortcut: impl Fn(Option<&str>, &mut App) -> Result<(), String> + Clone + 'static,
) -> Entity<InputState> {
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(initial.unwrap_or_default())
            .placeholder("Ctrl+Shift+S")
    });
    let submit = move |value: Option<&str>, window: &mut Window, cx: &mut App| {
        match save_shortcut(value, cx) {
            Ok(()) => window.close_dialog(cx),
            Err(e) => super::show_operation_error(
                window,
                cx,
                t("快捷键设置失败"),
                e,
                t("请调整组合键或根据提示排除问题后重试。"),
            ),
        }
    };
    let field = input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let input = field.clone();
        let submit_input = field.clone();
        let confirm = submit.clone();
        let save = submit.clone();
        let disable = submit.clone();
        dialog
            .title(t("全局唤起快捷键"))
            .min_w(px(340.))
            .on_ok(move |_, window, cx| {
                let value = submit_input.read(cx).value();
                confirm(Some(value.as_str()), window, cx);
                false
            })
            .content({
                let input = input.clone();
                move |content, _, _| {
                    content.child(
                        v_flex()
                            .gap_3()
                            .text_size(px(TS_MD))
                            .child(t("请输入带 Ctrl、Alt 或 Win 的组合键，例如 Ctrl+Shift+S。"))
                            .child(Input::new(&input)),
                    )
                }
            })
            .footer(
                h_flex()
                    .w_full()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("wake-hotkey-disable")
                            .outline()
                            .label(t("关闭快捷键"))
                            .on_click(move |_, window, cx| disable(None, window, cx)),
                    )
                    .child(
                        Button::new("wake-hotkey-save")
                            .primary()
                            .label(t("保存"))
                            .on_click(move |_, window, cx| {
                                let value = input.read(cx).value();
                                save(Some(value.as_str()), window, cx);
                            }),
                    ),
            )
    });
    window.defer(cx, {
        let input = input.clone();
        move |window, cx| {
            input.update(cx, |input, cx| {
                input.focus(window, cx);
                input.select_all(window, cx);
            });
        }
    });
    input
}

pub struct SettingsPage {
    #[cfg(windows)]
    auto_unlock: bool,
    /// SAP GUI 安装路径输入
    sap_logon_path: Entity<InputState>,
    #[cfg(windows)]
    connection_config_url: Entity<InputState>,
    #[cfg(windows)]
    saved_connection_config_url: String,
    #[cfg(windows)]
    sap_gui_download_url: Entity<InputState>,
    #[cfg(windows)]
    saved_sap_gui_download_url: String,
    /// 路径输入变化订阅
    _subscription: Subscription,
    /// 整页滚动 handle（滚动条 overlay 读取位置用）
    scroll: ScrollHandle,
    /// 后台改密等任务持锁时，重绘继续使用上次读到的设置。
    settings_snapshot: AppSettings,
}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = AppState::global(cx).store.clone();
        let settings_snapshot = store.lock().settings.clone();
        let path = settings_snapshot.sap_logon_path.clone().unwrap_or_default();

        let sap_logon_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t("SAP 安装目录或 sapshcut.exe 完整路径，留空自动检测"))
        });
        if !path.is_empty() {
            sap_logon_path.update(cx, |s, cx| s.set_value(path, window, cx));
        }
        #[cfg(windows)]
        let connection_config_url = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(settings_snapshot.connection_config_url.clone().unwrap_or_default())
                .placeholder("https://sap.example.com/fur/connections.sapconfig")
        });
        #[cfg(windows)]
        let saved_sap_gui_download_url = settings_snapshot.sap_gui_download_url.clone().unwrap_or_default();
        #[cfg(windows)]
        let sap_gui_download_url = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(saved_sap_gui_download_url.clone())
                .placeholder("https://sap.example.invalid/downloads/SAP-GUI.exe")
        });

        // 路径输入变化即时保存（只响应 Change——焦点/回车等其它 InputEvent
        // 也会触发订阅回调，此前每敲一键写盘多次）
        let subscription = cx.subscribe_in(
            &sap_logon_path,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Change) {
                    return;
                }
                this.save_sap_gui_path(window, cx);
            },
        );

        Self {
            #[cfg(windows)]
            auto_unlock: auth::auto_unlock_enabled(),
            sap_logon_path,
            #[cfg(windows)]
            connection_config_url,
            #[cfg(windows)]
            saved_connection_config_url: settings_snapshot.connection_config_url.clone().unwrap_or_default(),
            #[cfg(windows)]
            sap_gui_download_url,
            #[cfg(windows)]
            saved_sap_gui_download_url,
            _subscription: subscription,
            scroll: ScrollHandle::new(),
            settings_snapshot,
        }
    }

    #[cfg(windows)]
    pub(super) fn has_unsaved_urls(&self, cx: &App) -> bool {
        self.connection_config_url.read(cx).value().trim() != self.saved_connection_config_url
            || self.sap_gui_download_url.read(cx).value().trim() != self.saved_sap_gui_download_url
    }

    #[cfg(windows)]
    fn toggle_auto_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if super::unlock_page::authentication_pending(cx) || window.has_active_dialog(cx) {
            return;
        }
        let enable = !self.auto_unlock;
        let master = if enable {
            let Some(app) = AppState::global(cx).weak_app.as_ref().and_then(WeakEntity::upgrade) else {
                return;
            };
            Some(app.read(cx).master_password())
        } else {
            None
        };
        let store = AppState::global(cx).store.clone();
        let job = AuthenticationJob::begin(cx);
        cx.spawn_in(window, async move |this, window| {
            let result = window.background_executor().spawn(async move {
                auth::set_auto_unlock(&store, master.as_ref().map(|master| master.as_str()))
            }).await;
            drop(job);
            let _ = this.update_in(window, |page, window, cx| {
                page.auto_unlock = auth::auto_unlock_enabled();
                window.refresh();
                cx.notify();
                match result {
                    Ok(()) => window.push_notification(if enable {
                        t("已开启自动解锁，下次启动生效。")
                    } else {
                        t("已关闭自动解锁。")
                    }, cx),
                    Err(error) => super::show_operation_error(
                        window, cx, t("无法更改自动解锁"), error.to_string(),
                        t("请根据提示排除问题后重试。"),
                    ),
                }
            });
        }).detach();
        cx.notify();
    }

    #[cfg(windows)]
    fn save_sap_gui_download_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.sap_gui_download_url.read(cx).value();
        let result = if input.trim().is_empty() {
            Ok(None)
        } else {
            sap_backend::sap_gui_download::Package::parse(&input)
                .map(|package| Some(package.url().to_owned()))
        };
        let result = result.and_then(|url| {
            settings_cmd::update_settings(&AppState::global(cx).store, |settings| {
                settings.sap_gui_download_url = url.clone();
            })?;
            Ok(url)
        });
        match result {
            Ok(url) => {
                self.saved_sap_gui_download_url = url.unwrap_or_default();
                self.sap_gui_download_url.update(cx, |input, cx| {
                    input.set_value(self.saved_sap_gui_download_url.clone(), window, cx);
                });
                window.push_notification(t("安装包下载地址已保存。"), cx);
                cx.notify();
            }
            Err(error) => super::show_operation_error(window, cx, t("无法保存安装包下载地址"),
                error.to_string(), t("请核对填写的地址和本地存储权限后重试。")),
        }
    }

    #[cfg(windows)]
    fn check_sap_gui(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.sap_gui_download_url.read(cx).value().trim() != self.saved_sap_gui_download_url {
            super::show_operation_error(window, cx, t("安装包下载地址尚未保存"),
                t("本机下载地址有未保存的修改。" ).to_owned(), t("请保存后重新检测。"));
            return;
        }
        let custom_path = self.settings(cx).sap_logon_path;
        cx.spawn_in(window, async move |this, window| {
            let installed = window.background_executor().spawn(async move {
                use sap_backend::sap_automation;
                sap_automation::resolve_custom_path(custom_path.as_deref(), "sapshcut.exe")
                    .is_some_and(|path| sap_automation::validate_gui_launcher(&path).is_ok())
                    || sap_automation::detected_gui_launcher().is_some()
            }).await;
            let _ = this.update_in(window, |_, window, cx| {
                if installed {
                    window.push_notification(t("已检测到 SAP GUI。"), cx);
                } else {
                    super::sap_gui_download::show_missing(window, cx);
                }
            });
        }).detach();
    }

    #[cfg(windows)]
    fn save_connection_config_url(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.connection_config_url.read(cx).value();
        let result = if input.trim().is_empty() {
            Ok(None)
        } else {
            sap_backend::sapconfig::normalize_url(input.as_str()).map(Some)
        };
        let result = result.and_then(|url| {
            let store = &AppState::global(cx).store;
            settings_cmd::update_settings(store, |s| s.connection_config_url = url.clone())?;
            Ok(url)
        });
        match result {
            Ok(url) => {
                self.saved_connection_config_url = url.unwrap_or_default();
                self.connection_config_url.update(cx, |input, cx| {
                    input.set_value(self.saved_connection_config_url.clone(), window, cx);
                });
                window.push_notification(t("连接清单地址已保存。"), cx);
                if let Some(app) = AppState::global(cx).weak_app.clone().and_then(|app| app.upgrade()) {
                    app.update(cx, |app, cx| app.connection_subscription_changed(window, cx));
                }
                cx.notify();
            }
            Err(error) => super::show_operation_error(
                window, cx, t("无法保存连接清单地址"), error.to_string(),
                t("请核对填写的地址和本地存储权限后重试。"),
            ),
        }
    }

    fn browse_sap_gui_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = rfd::FileDialog::new()
            .set_parent(window)
            .set_title(t("请从 SAP GUI 安装目录选择 sapshcut.exe。"))
            .add_filter("SAP GUI (sapshcut.exe)", &["exe"])
            .pick_file()
        else {
            return;
        };
        self.apply_sap_gui_path(&path, window, cx);
    }

    #[cfg(windows)]
    fn sap_gui_download_controls(&self, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .gap_2()
            .pt_2()
            .child(div().text_size(px(TS_MD)).child(t("SAP GUI 安装包下载地址")))
            .child(Input::new(&self.sap_gui_download_url).text_size(px(TS_MD)))
            .child(div().text_size(px(TS_BASE)).text_color(cx.theme().muted_foreground)
                .child(t("填写安装包的 HTTPS 直达地址。留空并保存后使用事业部清单提供的地址。")))
            .child(h_flex().gap_2().flex_wrap().justify_end()
                .child(Button::new("set-save-sap-gui-download").outline().label(t("保存下载地址"))
                    .on_click(cx.listener(|page, _, window, cx| page.save_sap_gui_download_url(window, cx))))
                .child(Button::new("set-check-sap-gui").outline().label(t("检测 SAP GUI"))
                    .on_click(cx.listener(|page, _, window, cx| page.check_sap_gui(window, cx)))))
            .into_any_element()
    }

    fn apply_sap_gui_path(
        &mut self,
        path: &std::path::Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = path.to_string_lossy();
        let Ok(path) = sap_backend::sap_automation::validate_gui_launcher(&path) else {
            super::show_operation_error(
                window,
                cx,
                t("SAP GUI 安装不可用"),
                t("所选目录应包含 sapshcut.exe 和 sapgui.exe。").to_string(),
                t("请从 SAP GUI 安装目录选择 sapshcut.exe。"),
            );
            return;
        };
        self.sap_logon_path.update(cx, |input, cx| {
            input.set_value(path.to_string_lossy().into_owned(), window, cx);
        });
        // set_value 不触发 Change，浏览选择和手工编辑共用保存入口。
        self.save_sap_gui_path(window, cx);
    }

    fn save_sap_gui_path(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let path = self.sap_logon_path.read(cx).value().to_string();
        let path = (!path.is_empty()).then_some(path);
        let store = &AppState::global(cx).store;
        match settings_cmd::update_settings(store, |settings| settings.sap_logon_path = path) {
            Ok(()) => cx.notify(),
            Err(e) => super::show_operation_error(
                window,
                cx,
                t("SAP GUI 路径保存失败"),
                e.to_string(),
                t("请检查填写内容和本地存储权限后重试。"),
            ),
        }
    }

    /// 只修改本次操作涉及的设置项，保留其他任务已保存的设置。
    fn save_setting(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        mutate: impl FnOnce(&mut AppSettings),
    ) -> bool {
        let store = AppState::global(cx).store.clone();
        match settings_cmd::update_settings(&store, mutate) {
            Ok(()) => {
                // 只有保存成功才刷新从 store 派生的 UI（下拉标签等）
                cx.notify();
                true
            }
            Err(e) => {
                log::warn!("保存设置失败：{e}");
                window.push_notification(tf("设置保存失败：{e}", &[&e.to_string()]), cx);
                false
            }
        }
    }

    /// 读取当前设置
    fn settings(&self, cx: &App) -> AppSettings {
        AppState::global(cx)
            .store
            .try_lock()
            .map(|store| store.settings.clone())
            .unwrap_or_else(|_| self.settings_snapshot.clone())
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings(cx);
        self.settings_snapshot = settings.clone();

        // 主题
        let theme_current = match settings.theme.as_str() {
            "dark" => t("深色"),
            "light" => t("浅色"),
            _ => t("跟随系统"),
        }
        .to_string();
        let theme_options = vec![
            ("light".to_string(), t("浅色").to_string()),
            ("dark".to_string(), t("深色").to_string()),
            ("system".to_string(), t("跟随系统").to_string()),
        ];

        // 剪贴板 / 批量间隔（数值选项；变量按实际单位命名）
        let clip_secs: [(u32, &str); 5] = [
            (0, t("不清空")),
            (10, t("10 秒")),
            (20, t("20 秒")),
            (30, t("30 秒")),
            (60, t("60 秒")),
        ];
        let clip_current = clip_secs
            .iter()
            .find(|(v, _)| *v == settings.clipboard_clear_seconds)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| format!("{} {}", settings.clipboard_clear_seconds, t("秒")));
        let clip_options: Vec<(String, String)> = clip_secs
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();

        let batch_secs: [(u32, &str); 5] = [
            (0, t("无间隔")),
            (1, t("1 秒")),
            (2, t("2 秒")),
            (3, t("3 秒")),
            (5, t("5 秒")),
        ];
        let batch_current = batch_secs
            .iter()
            .find(|(v, _)| *v == settings.batch_login_interval)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| format!("{} {}", settings.batch_login_interval, t("秒")));
        let batch_options: Vec<(String, String)> = batch_secs
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();

        // 「最近使用」筛选窗口（天）：最近登录分组/按钮显示 N 天内登录过的凭据
        let recent_days: [(u32, &str); 5] = [
            (1, t("1 天")),
            (3, t("3 天")),
            (7, t("7 天")),
            (14, t("14 天")),
            (30, t("30 天")),
        ];
        let recent_current = recent_days
            .iter()
            .find(|(v, _)| *v == settings.recent_days)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| format!("{} {}", settings.recent_days, t("天")));
        let recent_options: Vec<(String, String)> = recent_days
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();

        // 界面语言（zh/en，切换后全窗口立即生效）
        let ui_lang_choices: Vec<(&str, &str)> = vec![("zh", t("中文")), ("en", "English")];
        let ui_lang_options: Vec<(String, String)> = ui_lang_choices
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();
        let ui_lang_current = ui_lang_choices
            .iter()
            .find(|(v, _)| *v == settings.ui_language)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| t("中文").to_string());

        // 默认登录语言（新增凭据预填；后端 Settings.default_language）
        let lang_choices: Vec<(&str, &str)> =
            vec![("ZH", t("中文")), ("EN", t("英文")), ("JA", t("日文"))];
        let lang_options: Vec<(String, String)> = lang_choices
            .iter()
            .map(|(v, l)| (v.to_string(), l.to_string()))
            .collect();
        let lang_current = lang_choices
            .iter()
            .find(|(v, _)| *v == settings.default_language)
            .map(|(_, l)| l.to_string())
            .unwrap_or_else(|| t("中文").to_string());

        // 高度跟随主界面（面板内容区）：absolute 锚定撑满可用区域，窗口越大可见内容越多。
        // 早期弹窗模式曾固定 620 上限；改面板后随窗口伸缩并启用原生滚动 + 滚动条指示。
        // 滚动条姿势与凭据列表一致（2026-10-05）：挂「不滚动的锚容器」，
        // 滚动的是内部子元素——gpui 会把滚动位移施加到全部子元素（含 absolute），
        // overlay 挂在滚动容器自身会跟着内容一起滚走（thumb 越滚越偏）
        v_flex()
            .absolute()
            .inset_0()
            .bg(cx.theme().secondary)
            .vertical_scrollbar(&self.scroll)
            .child(
                v_flex()
                    .id("settings-scroll")
                    .absolute()
                    .inset_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
            // 面板内四周留白：卡片不贴左右上边缘
            .px_5()
            .pt_3()
            .gap(px(10.))
            .pb_5()
            // === 窗口 ===
            .child(group_title(IconName::Monitor, t("窗口"), cx))
            .child(
                card(
                    vec![
                        #[cfg(windows)]
                        wake_hotkey_row(&settings, cx),
                        toggle_row(
                            "set-auto-start",
                            t("开机自启"),
                            Some(t("登录 Windows 后自动启动 SAP 登录管理器")),
                            settings.auto_start,
                            cx,
                            |this, window, cx| {
                                let enable = !this.settings(cx).auto_start;
                                // 注册表操作失败时不同步保存设置：开关必须与系统事实一致。
                                if let Err(e) = state::set_auto_start(enable) {
                                    window.push_notification(
                                        tf("开机自启设置失败：{e}", &[&e]),
                                        cx,
                                    );
                                    return;
                                }
                                this.save_setting(window, cx, |s| s.auto_start = enable);
                                cx.notify();
                            },
                        ),
                        toggle_row(
                            "set-minimize-to-tray",
                            t("最小化到托盘"),
                            Some(t("最小化时隐藏窗口，从托盘左键唤回")),
                            settings.minimize_to_tray,
                            cx,
                            |this, window, cx| {
                                let enable = !this.settings(cx).minimize_to_tray;
                                this.save_setting(window, cx, |s| s.minimize_to_tray = enable);
                                cx.notify();
                            },
                        ),
                    ],
                    cx,
                ),
            )
            // === 外观 ===
            .child(group_title(IconName::Palette, t("外观"), cx))
            .child(
                card(
                    vec![
                        choice_row(
                            "set-theme",
                            t("主题"),
                            None,
                            settings.theme.clone(),
                            theme_current,
                            theme_options,
                            cx,
                            |_, v, window, cx| {
                                crate::ui::apply_theme_and_save(&v, window, cx);
                            },
                        ),
                        toggle_row(
                            "set-island",
                            t("Island 布局"),
                            Some(t("内容区浮为圆角岛，侧栏与顶部贴边，间隙透出窗口底色；关闭恢复经典布局")),
                            settings.island_layout,
                            cx,
                            |this, window, cx| {
                                let enable = !this.settings(cx).island_layout;
                                this.save_setting(window, cx, |s| s.island_layout = enable);
                                // SapApp::render 每帧从 store 读 island_layout，
                                // 全窗口重绘后立即生效
                                window.refresh();
                            },
                        ),
                        choice_row(
                            "set-ui-language",
                            t("界面语言"),
                            Some(t("切换后立即生效")),
                            settings.ui_language.clone(),
                            ui_lang_current,
                            ui_lang_options,
                            cx,
                            |this, v, window, cx| {
                                if !this.save_setting(window, cx, |settings| settings.ui_language = v.clone()) {
                                    return;
                                }
                                crate::ui::i18n::set_lang(&v);
                                // 重烘焙构造期写入 InputState 的静态文案
                                // （搜索框占位符不随 refresh 重渲染更新）
                                super::request_language_refresh(window, cx);
                                window.refresh();
                            },
                        ),
                        choice_row(
                            "set-default-language",
                            t("默认登录语言"),
                            Some(t("新增凭据时预填的 SAP 登录语言")),
                            settings.default_language.clone(),
                            lang_current,
                            lang_options,
                            cx,
                            |this, v, window, cx| {
                                this.save_setting(window, cx, |s| s.default_language = v);
                            },
                        ),
                    ],
                    cx,
                ),
            )
            // === 安全 ===
            .child(group_title(IconName::ShieldCheck, t("安全"), cx))
            .child(
                card(
                    vec![
                        #[cfg(windows)]
                        toggle_row(
                            "set-auto-unlock",
                            t("启动时自动解锁"),
                            Some(t("使用当前 Windows 账号保护解锁信息。手动锁定后仍需输入主密码。")),
                            self.auto_unlock,
                            cx,
                            Self::toggle_auto_unlock,
                        ),
                        choice_row(
                            "set-clip",
                            t("剪贴板自动清空"),
                            Some(t("复制密码后到时自动清空剪贴板")),
                            settings.clipboard_clear_seconds.to_string(),
                            clip_current,
                            clip_options,
                            cx,
                            |this, v, window, cx| {
                                let v = v.parse().unwrap_or(20);
                                this.save_setting(window, cx, |s| s.clipboard_clear_seconds = v);
                            },
                        ),
                        // 修改主密码
                        h_flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .px(px(14.))
                            .py(px(11.))
                            .child(row_label(
                                t("修改主密码"),
                                Some(t("所有凭据将用新密码重新加密")),
                                cx,
                            ))
                            .child(
                                Button::new("set-change-password")
                                    .outline()
                                    .large()
                                    .label(t("修改…"))
                                    .on_click(cx.listener(|_, _, window, cx| {
                                        // 修改主密码对话框不需要当前主密码（用户重新输入旧密码），
                                        // 不再为它克隆一份明文副本
                                        open_change_password_dialog(window, cx);
                                    })),
                            )
                            .into_any_element(),
                    ],
                    cx,
                ),
            )
            // === 登录 ===
            .child(group_title(IconName::LogIn, t("登录"), cx))
            .child(
                card(
                    vec![
                        choice_row(
                            "set-batch",
                            t("批量登录间隔"),
                            Some(t("批量登录多个凭据时的间隔时间")),
                            settings.batch_login_interval.to_string(),
                            batch_current,
                            batch_options,
                            cx,
                            |this, v, window, cx| {
                                let v = v.parse().unwrap_or(2);
                                this.save_setting(window, cx, |s| s.batch_login_interval = v);
                            },
                        ),
                        choice_row(
                            "set-recent-days",
                            t("最近使用范围"),
                            Some(t("「最近使用 / 最近登录」只显示 N 天内登录过的凭据")),
                            settings.recent_days.to_string(),
                            recent_current,
                            recent_options,
                            cx,
                            |this, v, window, cx| {
                                let v = v.parse().unwrap_or(7);
                                this.save_setting(window, cx, |s| s.recent_days = v);
                            },
                        ),
                        // SAP GUI 安装路径（堆叠行）
                        v_flex()
                            .gap(px(6.))
                            .px(px(14.))
                            .py(px(11.))
                            .child(
                                div()
                                    .text_size(px(TS_MD))
                                    .text_color(cx.theme().foreground)
                                    .child(t("SAP GUI 安装路径")),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(div().min_w_0().flex_1().child(
                                        Input::new(&self.sap_logon_path).text_size(px(TS_MD)),
                                    ))
                                    .child(
                                        Button::new("set-browse-sap-gui")
                                            .flex_shrink_0()
                                            .outline()
                                            .label(t("浏览…"))
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.browse_sap_gui_path(window, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(TS_BASE))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t("可填 SAP GUI 安装目录或 sapshcut.exe 完整路径。留空时自动检测，已有的 saplogon.exe 路径也可定位同目录的启动程序。")),
                            )
                            .children({
                                #[cfg(windows)]
                                let controls = Some(self.sap_gui_download_controls(cx));
                                #[cfg(not(windows))]
                                let controls = None::<AnyElement>;
                                controls
                            })
                            .into_any_element(),
                    ],
                    cx,
                ),
            )
            .children({
                #[cfg(windows)]
                let section = Some(
                card(vec![v_flex().gap_2().px(px(14.)).py(px(11.))
                    .child(div().text_size(px(TS_MD)).child(t("连接更新")))
                    .child(div().text_size(px(TS_BASE)).child(t("事业部连接清单地址")))
                    .child(Input::new(&self.connection_config_url).text_size(px(TS_MD)))
                    .child(div().text_size(px(TS_BASE)).text_color(cx.theme().muted_foreground)
                        .child(t("保存后自动检查。留空并保存可关闭订阅。")))
                    .child(h_flex().flex_wrap().justify_end().gap_2()
                        .child(Button::new("check-connection-config-url")
                            .outline().label(t("检查连接更新"))
                            .on_click(cx.listener(|page, _, window, cx| {
                                if page.connection_config_url.read(cx).value().trim() != page.saved_connection_config_url {
                                    super::show_operation_error(window, cx, t("暂不能检查连接更新"),
                                        t("连接清单地址有未保存的修改。").into(), t("请先保存地址，再检查更新。"));
                                } else if let Some(app) = AppState::global(cx).weak_app.as_ref().and_then(WeakEntity::upgrade) {
                                    app.update(cx, |app, cx| app.check_connection_updates(true, window, cx));
                                }
                            })))
                        .child(Button::new("save-connection-config-url")
                        .outline().label(t("保存"))
                        .on_click(cx.listener(|page, _, window, cx| page.save_connection_config_url(window, cx)))))
                    .into_any_element()], cx),
                );
                #[cfg(not(windows))]
                let section = None::<AnyElement>;
                section
            })
            // === 列表 ===
            .child(group_title(IconName::List, t("列表"), cx))
            .child(
                card(
                    vec![
                        toggle_row(
                            "set-compact-mode",
                            t("紧凑模式"),
                            Some(t("更小的卡片高度，列表显示更多凭据")),
                            settings.compact_mode,
                            cx,
                            |this, window, cx| {
                                let enable = !this.settings(cx).compact_mode;
                                this.save_setting(window, cx, |s| s.compact_mode = enable);
                                // 通知主界面立即应用新卡片高度
                                if let Some(page) = AppState::global(cx)
                                    .main_page
                                    .clone()
                                    .and_then(|w| w.upgrade())
                                {
                                    page.update(cx, |_, cx| cx.notify());
                                }
                            },
                        ),
                    ],
                    cx,
                ),
            )
        )
    }
}

/// 修改主密码表单。回车和确认按钮共用同一提交入口。
struct ChangePasswordForm {
    old: Entity<InputState>,
    new: Entity<InputState>,
    confirm: Entity<InputState>,
    submitting: bool,
    saved: bool,
}

fn pw_field(label: &str, state: &Entity<InputState>, disabled: bool, cx: &App) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .text_size(px(TS_MD))
                .text_color(super::tokens::text_secondary(cx))
                .child(label.to_string()),
        )
        .child(Input::new(state).mask_toggle().disabled(disabled))
}

impl ChangePasswordForm {
    fn clear_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for input in [&self.old, &self.new, &self.confirm] {
            input.update(cx, |state, cx| state.set_value(String::new(), window, cx));
        }
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saved || self.submitting {
            return;
        }
        // v4 Should #15：改密表单的三份明文也不得裸留在堆上
        let old = zeroize::Zeroizing::new(self.old.read(cx).value().to_string());
        let new = zeroize::Zeroizing::new(self.new.read(cx).value().to_string());
        let confirm = zeroize::Zeroizing::new(self.confirm.read(cx).value().to_string());

        let validation_error = if old.is_empty() {
            Some(t("请输入当前主密码"))
        } else if new.is_empty() {
            Some(t("请输入新主密码"))
        } else if new.chars().count() < 6 {
            Some(t("新主密码至少 6 位"))
        } else if new.as_str() != confirm.as_str() {
            Some(t("两次输入的新密码不一致"))
        } else {
            None
        };
        if let Some(message) = validation_error {
            Self::show_error(window, cx, message.into(), t("请核对输入后重试。"));
            return;
        }

        if matches!(super::window_finish_state_for(cx, true), super::WindowFinish::Busy) {
            Self::show_error(
                window,
                cx,
                t("当前有操作正在进行。").into(),
                t("请等待操作完成后重试。"),
            );
            return;
        }

        let job = AuthenticationJob::begin(cx);
        let session = AppState::global(cx).main_page.clone();
        let store = AppState::global(cx).store.clone();
        self.submitting = true;
        window.refresh();
        cx.notify();
        cx.spawn_in(window, async move |form, window| {
            let result = window
                .background_executor()
                .spawn(async move { auth::change_master_password(&store, old.as_str(), new.as_str()) })
                .await;
            drop(job);

            let _ = window.update(|window, cx| {
                let form = form.upgrade();
                if let Some(form) = &form {
                    form.update(cx, |form, cx| {
                        form.submitting = false;
                        if result.is_ok() {
                            form.saved = true;
                            form.clear_inputs(window, cx);
                        }
                        cx.notify();
                    });
                }
                if session != AppState::global(cx).main_page {
                    return;
                }
                window.refresh();
                match result {
                    Ok(()) => {
                        // 即使弹窗已由程序关闭，当前会话仍持有旧密码，必须重新解锁。
                        if let Some(app) = AppState::global(cx)
                            .weak_app
                            .as_ref()
                            .and_then(WeakEntity::upgrade)
                        {
                            if form.is_some() {
                                window.close_dialog(cx);
                            }
                            app.update(cx, |app, cx| app.relock_after_password_change(window, cx));
                            window.push_notification(t("主密码已修改，请重新解锁"), cx);
                        }
                    }
                    Err(CommandError::BadMasterPassword) if form.is_some() => Self::show_error(
                        window,
                        cx,
                        t("主密码错误").into(),
                        t("请核对输入后重试。"),
                    ),
                    Err(e) if form.is_some() => Self::show_error(
                        window,
                        cx,
                        e.to_string(),
                        t("请根据提示排除问题后重试。"),
                    ),
                    Err(_) => {}
                }
            });
        })
        .detach();
    }

    fn show_error(window: &mut Window, cx: &mut App, message: String, next_step: &'static str) {
        super::show_operation_error(window, cx, t("修改主密码失败"), message, next_step);
    }
}

impl Render for ChangePasswordForm {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();
        let old = self.old.clone();
        let new = self.new.clone();
        let confirm = self.confirm.clone();
        let submitting = self.submitting;

        v_flex()
            .gap_3()
            .pb_2()
            .w_full()
            .child(pw_field(t("当前主密码"), &old, submitting, cx))
            .child(pw_field(t("新主密码（至少 6 位）"), &new, submitting, cx))
            .child(pw_field(t("再次输入新主密码"), &confirm, submitting, cx))
            .child(
                Button::new("change-pw-confirm")
                    .primary()
                    .label(if submitting { t("正在修改主密码…") } else { t("确认修改") })
                    .loading(submitting)
                    .disabled(submitting)
                    .w_full()
                    .on_click(move |_, window, cx| {
                        if let Some(form) = weak.upgrade() {
                            form.update(cx, |f, cx| f.submit(window, cx));
                        }
                    }),
            )
    }
}

/// 修改主密码弹窗：旧密码 + 新密码 + 确认新密码
fn open_change_password_dialog(window: &mut Window, cx: &mut App) -> Entity<ChangePasswordForm> {
    let old_state = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(t("当前主密码"))
    });
    let new_state = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(t("新主密码（至少 6 位）"))
    });
    let confirm_state = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(t("再次输入新主密码"))
    });

    let form = cx.new(|cx: &mut Context<ChangePasswordForm>| {
        for input in [&old_state, &new_state, &confirm_state] {
            cx.subscribe_in(input, window, |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            })
            .detach();
        }
        ChangePasswordForm {
            old: old_state,
            new: new_state,
            confirm: confirm_state,
            submitting: false,
            saved: false,
        }
    });

    let dialog_form = form.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let form = dialog_form.clone();
        let submitting = form.read(cx).submitting;
        dialog
            .title(t("修改主密码"))
            .min_w(px(340.))
            .close_button(!submitting)
            .keyboard(!submitting)
            .overlay_closable(!submitting)
            // 防止提交后、重绘前触发旧的关闭操作。
            .on_cancel({
                let form = form.clone();
                move |_, window, cx| {
                    if form.read(cx).submitting {
                        return false;
                    }
                    form.update(cx, |form, cx| form.clear_inputs(window, cx));
                    true
                }
            })
            // 输入框的回车由表单提交处理，禁止弹窗自行关闭。
            .on_ok(|_, _, _| false)
            .content(move |content, _, _| content.child(form.clone()))
    });
    form
}

#[cfg(test)]
mod tests {
    use super::open_change_password_dialog;
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{
        div, AppContext as _, Context, IntoElement, Render, TestAppContext, TestDispatcher, Window,
    };

    struct EmptyView;

    impl Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn sap_gui_selection_validates_before_saving() {
        use super::{AppState, SettingsPage};
        use std::{env, fs, path::Path};

        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| EmptyView);
            Root::new(view, window, cx)
        });
        cx.update(|window, cx| {
            let page = cx.new(|cx| SettingsPage::new(window, cx));
            let input = page.read(cx).sap_logon_path.clone();
            let previous = "D:/SAP/FrontEnd/SAPGUI/sapshcut.exe";
            let saved_before = page.read(cx).settings(cx).sap_logon_path;
            input.update(cx, |input, cx| input.set_value(previous, window, cx));
            page.update(cx, |page, cx| {
                page.apply_sap_gui_path(Path::new("saplogon.exe"), window, cx);
            });
            assert!(window.has_active_dialog(cx));
            assert_eq!(input.read(cx).value().as_str(), previous);
            assert_eq!(page.read(cx).settings(cx).sap_logon_path, saved_before);
            window.close_dialog(cx);
            assert!(!window.has_active_dialog(cx));

            let fixture = env::current_exe()
                .unwrap()
                .with_file_name(format!("sap-gui-fixture-{}", std::process::id()));
            fs::create_dir(&fixture).unwrap();
            let shortcut = fixture.join("sapshcut.exe");
            let gui = fixture.join("sapgui.exe");
            fs::write(&shortcut, []).unwrap();
            fs::write(&gui, []).unwrap();
            page.update(cx, |page, cx| page.apply_sap_gui_path(&shortcut, window, cx));
            fs::remove_file(gui).unwrap();
            fs::remove_file(&shortcut).unwrap();
            fs::remove_dir(fixture).unwrap();

            assert!(!window.has_active_dialog(cx));
            assert_eq!(input.read(cx).value().as_str(), shortcut.to_str().unwrap());
            let saved = sap_backend::storage::init_store().unwrap();
            assert_eq!(saved.settings.sap_logon_path.as_deref(), shortcut.to_str());
            let reopened = cx.new(|cx| SettingsPage::new(window, cx));
            assert_eq!(
                reopened.read(cx).sap_logon_path.read(cx).value().as_str(),
                shortcut.to_str().unwrap(),
            );
        });
    }

    #[cfg(debug_assertions)]
    #[test]
    fn settings_description_wraps_in_a_narrow_row() {
        use gpui_kit::component::h_flex;
        use gpui_kit::{px, size, ParentElement as _, Styled as _};

        struct SampleRow;
        impl Render for SampleRow {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                h_flex()
                    .w_full()
                    .gap_2()
                    .child(super::row_label(
                        "全局唤起快捷键",
                        Some("从其他应用唤起窗口并打开命令面板。 The command palette opens when the shortcut is used."),
                        cx,
                    ))
                    .child(div().w(px(145.)).flex_shrink_0().child("Ctrl+Shift+S"))
            }
        }

        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| SampleRow);
            Root::new(view, window, cx)
        });
        let mut description = |width| {
            cx.simulate_resize(size(px(width), px(450.)));
            cx.update(|window, cx| window.draw(cx).clear(cx));
            cx.debug_bounds("settings-description").unwrap().size
        };
        let wide = description(760.);
        let narrow = description(430.);
        assert!(narrow.width <= px(430. - 145.));
        assert!(narrow.height > wide.height);
    }

    #[cfg(windows)]
    #[test]
    fn wake_hotkey_dialog_keeps_input_after_failure_and_closes_on_success() {
        use std::{cell::Cell, rc::Rc};

        let submissions = Rc::new(Cell::new(0));
        let attempts = submissions.clone();
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| EmptyView);
            Root::new(view, window, cx)
        });
        let input = cx.update(|window, cx| {
            let input = super::open_wake_hotkey_dialog(
                Some("Ctrl+Shift+S".into()),
                window,
                cx,
                move |value, _| {
                    assert_eq!(value, Some("Ctrl+Alt+F7"));
                    attempts.set(attempts.get() + 1);
                    if attempts.get() == 1 {
                        return Err("Shortcut already registered".into());
                    }
                    Ok(())
                },
            );
            window.draw(cx).clear(cx);
            input.update(cx, |input, cx| {
                input.set_value("Ctrl+Alt+F7", window, cx);
                input.focus(window, cx);
            });
            window.draw(cx).clear(cx);
            input
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            assert_eq!(submissions.get(), 1);
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            assert!(window.has_active_dialog(cx), "editor must stay open");
            assert_eq!(input.read(cx).value().as_str(), "Ctrl+Alt+F7");
            window.draw(cx).clear(cx);
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            assert_eq!(submissions.get(), 2);
            assert!(!window.has_active_dialog(cx));
        });
    }

    #[test]
    fn enter_submits_and_validation_dialog_preserves_the_form() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(gpui_kit::init);
        let (_, cx) = cx.add_window_view(|window, cx| {
            let view = cx.new(|_| EmptyView);
            Root::new(view, window, cx)
        });
        let confirm = cx.update(|window, cx| {
            let form = open_change_password_dialog(window, cx);
            let form = form.read(cx);
            let old = form.old.clone();
            let new = form.new.clone();
            let confirm = form.confirm.clone();
            old.update(cx, |input, cx| input.set_value("test-current", window, cx));
            new.update(cx, |input, cx| input.set_value("test-replacement", window, cx));
            confirm.update(cx, |input, cx| input.set_value("test-mismatch", window, cx));
            window.draw(cx).clear(cx);
            confirm.update(cx, |input, cx| input.focus(window, cx));
            window.draw(cx).clear(cx);
            confirm
        });
        cx.simulate_keystrokes("enter");
        cx.update(|window, cx| {
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            assert!(
                window.has_active_dialog(cx),
                "the original form must remain open"
            );
            assert_eq!(confirm.read(cx).value().as_str(), "test-mismatch");
            window.close_dialog(cx);
            assert!(!window.has_active_dialog(cx));
        });
    }
}
