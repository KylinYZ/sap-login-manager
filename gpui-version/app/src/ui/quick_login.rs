//! 独立的快捷登录窗口，只保留连接选择和登录。

use std::{cmp::Reverse, collections::HashSet, sync::Mutex};

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Icon, Root, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sap_backend::StoreData;

use crate::state::AppState;

use super::{
    credential_card,
    i18n::{t, tf},
    main_page::MainPage,
    tokens,
};

#[derive(Default)]
struct QuickLoginWindow(Option<WindowHandle<Root>>);
impl Global for QuickLoginWindow {}

struct Connection {
    id: String,
    name: String,
    environment: String,
    account: String,
    needs_info: bool,
}

struct ConnectionSnapshot {
    id: String,
    name: String,
    environment: String,
    account_fields: [String; 3],
    needs_info: bool,
    order: (bool, bool, u32, Option<chrono::DateTime<chrono::Utc>>),
}

fn load_connections(store: &Mutex<StoreData>) -> Result<Vec<Connection>, String> {
    let mut snapshots: Vec<_> = {
        let store = store.lock().map_err(|e| format!("存储锁不可用: {e}"))?;
        let hidden: HashSet<&str> = store
            .settings
            .hidden_in_simple
            .iter()
            .map(String::as_str)
            .collect();
        let pinned: HashSet<&str> = store
            .settings
            .pinned_credential_ids
            .iter()
            .map(String::as_str)
            .collect();
        store
            .credentials
            .iter()
            .filter(|item| !hidden.contains(item.id.as_str()))
            .map(|item| ConnectionSnapshot {
                id: item.id.clone(),
                name: item
                    .display_name
                    .as_ref()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(&item.connection_id)
                    .clone(),
                environment: item.environment.clone(),
                account_fields: [
                    item.system_id.clone(),
                    item.client.clone(),
                    item.username.clone(),
                ],
                needs_info: credential_card::login_disabled_hint(item).is_some(),
                order: (
                    pinned.contains(item.id.as_str()),
                    item.is_favorite,
                    item.login_count,
                    item.last_login_at,
                ),
            })
            .collect()
    };
    // 同级连接保留存储顺序，与原先两次稳定排序的结果一致。
    snapshots.sort_by_key(|snapshot| Reverse(snapshot.order));
    Ok(snapshots
        .into_iter()
        .map(|snapshot| {
            let account = snapshot
                .account_fields
                .iter()
                .map(String::as_str)
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ");
            Connection {
                id: snapshot.id,
                name: snapshot.name,
                environment: snapshot.environment,
                account,
                needs_info: snapshot.needs_info,
            }
        })
        .collect())
}

struct QuickLogin {
    page: WeakEntity<MainPage>,
    connections: Vec<Connection>,
    selected: Option<usize>,
    submitting: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
}

pub(crate) fn open(page: WeakEntity<MainPage>, main: &mut Window, cx: &mut App) {
    if let Some(handle) = cx
        .try_global::<QuickLoginWindow>()
        .and_then(|state| state.0)
    {
        if handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
        {
            return;
        }
    }
    let connections = match load_connections(&AppState::global(cx).store) {
        Ok(connections) => connections,
        Err(error) => {
            show_open_error(main, cx, error);
            return;
        }
    };

    let bounds = Bounds::centered(None, size(px(455.), px(395.)), cx);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some(t("快速登录").into()),
            appears_transparent: true,
            ..Default::default()
        }),
        kind: WindowKind::PopUp,
        is_resizable: false,
        is_minimizable: false,
        ..Default::default()
    };
    match cx.open_window(options, move |window, cx| {
        let view = cx.new(|cx| QuickLogin {
            page,
            connections,
            selected: None,
            submitting: false,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
        });
        view.read(cx).focus.clone().focus(window, cx);
        let weak = view.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.upgrade().is_none_or(|view| !view.read(cx).submitting)
        });
        cx.new(|cx| Root::new(view, window, cx))
    }) {
        Ok(handle) => cx.set_global(QuickLoginWindow(Some(handle))),
        Err(error) => show_open_error(main, cx, error.to_string()),
    }
}

fn show_open_error(window: &mut Window, cx: &mut App, message: String) {
    #[cfg(windows)]
    crate::native_integration::show_main_window(window);
    super::show_operation_error(
        window,
        cx,
        t("无法打开快速登录"),
        message,
        t("请根据提示排除问题后重试。"),
    );
}

pub(super) fn close_on_lock(cx: &mut App) {
    let Some(handle) = cx
        .try_global::<QuickLoginWindow>()
        .and_then(|state| state.0)
    else {
        return;
    };
    cx.set_global(QuickLoginWindow::default());
    let _ = handle.update(cx, |_, window, _| window.remove_window());
}

impl QuickLogin {
    fn login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting || window.has_active_dialog(cx) {
            return;
        }
        let Some(item) = self.selected.and_then(|index| self.connections.get(index)) else {
            return;
        };
        let Some(page) = self.page.upgrade() else {
            window.remove_window();
            return;
        };
        let id = item.id.clone();
        let weak = cx.weak_entity();
        self.submitting = page.update(cx, |page, cx| {
            page.login_with_completion(id, window, cx, move |success, window, cx| {
                if success {
                    window.remove_window();
                } else if let Some(view) = weak.upgrade() {
                    view.update(cx, |view, cx| {
                        view.submitting = false;
                        cx.notify();
                    });
                }
            })
        });
        if !self.submitting && !window.has_active_dialog(cx) {
            super::show_operation_error(
                window,
                cx,
                t("登录失败"),
                t("当前有操作正在进行。").into(),
                t("请稍后再试。"),
            );
        }
        cx.notify();
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control
            || modifiers.alt
            || modifiers.platform
            || modifiers.shift
            || window.has_active_dialog(cx)
            || self.submitting
        {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" => window.remove_window(),
            "enter" => self.login(window, cx),
            key @ ("up" | "down") if !self.connections.is_empty() => {
                let index = match (self.selected, key) {
                    (Some(index), "up") => index.saturating_sub(1),
                    (Some(index), _) => (index + 1).min(self.connections.len() - 1),
                    (None, _) => 0,
                };
                self.selected = Some(index);
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn row(&self, index: usize, view: WeakEntity<Self>, cx: &App) -> AnyElement {
        let item = &self.connections[index];
        let selected = self.selected == Some(index);
        let (env_bg, env_fg) = tokens::env_soft_colors(&item.environment, cx);
        h_flex()
            .id(SharedString::from(item.id.clone()))
            .debug_selector(|| "quick-login-connection".into())
            .h(px(51.))
            .mx_2()
            .px_3()
            .gap_3()
            .rounded(px(tokens::R_INNER))
            .when(selected, |row| row.bg(cx.theme().list_active))
            .when(!self.submitting, |row| {
                row.cursor_pointer().when(!selected, |row| {
                    row.hover(|style| style.bg(cx.theme().secondary))
                })
            })
            .on_click(move |event: &ClickEvent, window, cx| {
                let Some(view) = view.upgrade() else {
                    return;
                };
                view.update(cx, |this, cx| {
                    if this.submitting {
                        return;
                    }
                    this.selected = Some(index);
                    this.focus.focus(window, cx);
                    let mods = event.modifiers();
                    if event.click_count() == 2
                        && !mods.control
                        && !mods.alt
                        && !mods.platform
                        && !mods.shift
                    {
                        this.login(window, cx);
                    } else {
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .size(px(7.))
                    .flex_none()
                    .rounded_full()
                    .bg(tokens::env_dot_color(&item.environment)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(tokens::TS_LG))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(item.name.clone()),
                    )
                    .when(!item.account.is_empty(), |column| {
                        column.child(
                            div()
                                .truncate()
                                .text_size(px(tokens::TS_BASE))
                                .text_color(cx.theme().muted_foreground)
                                .child(item.account.clone()),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .rounded(px(tokens::R_INNER))
                    .px_2()
                    .py_1()
                    .text_size(px(tokens::TS_BASE))
                    .bg(env_bg)
                    .text_color(env_fg)
                    .child(
                        credential_card::env_label(&item.environment)
                            .unwrap_or_else(|| t("未分类")),
                    ),
            )
            .when(item.needs_info, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(tokens::TS_BASE))
                        .text_color(cx.theme().warning)
                        .child(t("待补全")),
                )
            })
            .into_any_element()
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::{load_connections, Connection, MainPage, QuickLogin};
    use crate::state::AppState;
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{
        AppContext as _, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext,
        TestDispatcher, UniformListScrollHandle,
    };
    use sap_backend::models::Credential;
    use std::sync::Mutex;

    #[test]
    fn quick_login_snapshot_filters_hidden_connections_and_preserves_sort_order() {
        let credential = |id: &str, is_favorite, login_count, last_login: Option<i64>| Credential {
            id: id.into(),
            display_name: Some("  ".into()),
            connection_id: id.into(),
            client: "100".into(),
            username: "DEMO_USER".into(),
            language: "EN".into(),
            snc_enabled: true,
            snc_sso: true,
            is_favorite,
            login_count,
            last_login_at: last_login
                .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0)),
            ..Default::default()
        };
        let mut store = sap_backend::storage::create_empty_store();
        store.credentials = vec![
            credential("tied-first", false, 3, Some(1)),
            credential("recent", false, 3, Some(2)),
            credential("pinned", false, 0, None),
            credential("frequent", false, 4, None),
            credential("favorite", true, 0, None),
            credential("tied-second", false, 3, Some(1)),
            credential("pinned-favorite", true, 0, None),
            credential("hidden", true, 5, None),
        ];
        store.settings.pinned_credential_ids =
            vec!["pinned".into(), "hidden".into(), "pinned-favorite".into()];
        store.settings.hidden_in_simple = vec!["hidden".into()];
        let connections = load_connections(&Mutex::new(store)).unwrap();
        let ids: Vec<_> = connections.iter().map(|item| item.id.as_str()).collect();
        assert_eq!(
            ids,
            [
                "pinned-favorite",
                "pinned",
                "favorite",
                "frequent",
                "recent",
                "tied-first",
                "tied-second"
            ]
        );
        assert_eq!(connections[0].name, "pinned-favorite");
        assert_eq!(connections[0].account, "100 · DEMO_USER");
        assert!(!connections[0].needs_info);
    }

    #[test]
    fn quick_login_selects_on_single_click_and_validates_on_double_click() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            AppState::global(cx).store.lock().credentials = vec![sap_backend::models::Credential {
                id: "quick-login-fixture".into(),
                connection_id: "DEMO".into(),
                ..Default::default()
            }];
        });
        let mut views = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let page = cx.new(|cx| {
                MainPage::new(
                    super::super::MasterSecret::new("fixture".into()),
                    window,
                    cx,
                )
            });
            let view = cx.new(|cx| QuickLogin {
                page: page.downgrade(),
                connections: vec![Connection {
                    id: "quick-login-fixture".into(),
                    name: "示例 SAP 连接".into(),
                    account: "DEV · 100 · DEMO_USER".into(),
                    environment: "development".into(),
                    needs_info: true,
                }],
                selected: None,
                submitting: false,
                focus: cx.focus_handle(),
                scroll: UniformListScrollHandle::new(),
            });
            views = Some((page, view.clone()));
            Root::new(view, window, cx)
        });
        let (_page, view) = views.unwrap();
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx
            .debug_bounds("quick-login-connection")
            .expect("first row painted");
        let position = row.center();
        cx.simulate_click(position, Modifiers::default());
        cx.update(|window, cx| {
            assert_eq!(view.read(cx).selected, Some(0));
            assert!(!window.has_active_dialog(cx));
            window.draw(cx).clear(cx);
        });
        cx.simulate_event(MouseDownEvent {
            button: MouseButton::Left,
            position,
            click_count: 2,
            ..Default::default()
        });
        cx.simulate_event(MouseUpEvent {
            button: MouseButton::Left,
            position,
            click_count: 2,
            ..Default::default()
        });
        cx.update(|window, cx| {
            assert!(
                window.has_active_dialog(cx),
                "missing connection fields must block launch"
            );
            window.close_dialog(cx);
            assert_eq!(view.read(cx).selected, Some(0));
            assert!(!view.read(cx).submitting);
        });
    }
}

impl Render for QuickLogin {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.connections.len();
        let entity = cx.entity();
        let list = uniform_list("quick-login-list", count, move |range, _, cx| {
            let view = entity.read(cx);
            range
                .map(|index| view.row(index, entity.downgrade(), cx))
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .w_full()
        .h_full();
        v_flex()
            .id("quick-login")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                h_flex()
                    .flex_none()
                    .px_4()
                    .h(px(56.))
                    .gap_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(
                        Icon::new(IconName::LogIn)
                            .size_4()
                            .text_color(cx.theme().primary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(tokens::TS_XL))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t("快速登录")),
                    )
                    .child(
                        Button::new("quick-login-close")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .accessibility_label(t("关闭"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                if !this.submitting && !window.has_active_dialog(cx) {
                                    window.remove_window();
                                }
                            })),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .py_2()
                    .when(count > 0, |body| {
                        body.relative().vertical_scrollbar(&self.scroll).child(list)
                    })
                    .when(count == 0, |body| {
                        body.items_center()
                            .justify_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(tokens::TS_LG))
                                    .child(t("暂无可显示的连接")),
                            )
                            .child(
                                div()
                                    .text_size(px(tokens::TS_BASE))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t("请在主界面添加连接或开启连接的精简显示。")),
                            )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .px_4()
                    .h(px(36.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().secondary)
                    .text_size(px(tokens::TS_BASE))
                    .text_color(cx.theme().muted_foreground)
                    .child(if self.submitting {
                        t("登录中…")
                    } else {
                        t("双击或按 Enter 登录")
                    })
                    .child(tf("{n} 个连接", &[&count.to_string()])),
            )
    }
}
