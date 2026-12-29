//! 主窗口和临时弹窗共用的快速登录界面。

use std::{cmp::Reverse, collections::HashSet, sync::Mutex};

use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Icon, Root, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use sap_backend::StoreData;

use crate::state::AppState;

use super::{
    cred_filter::{archived_group_ids, is_archived_connection},
    credential_card,
    i18n::{t, tf},
    main_page::MainPage,
    tokens,
};

#[derive(Default)]
struct QuickLoginWindow(Option<WindowHandle<Root>>);

#[cfg(all(test, debug_assertions))]
pub(super) fn popup_is_open(cx: &App) -> bool {
    cx.try_global::<QuickLoginWindow>().and_then(|popup| popup.0).is_some()
}
impl Global for QuickLoginWindow {}

const ROW_HEIGHT: f32 = 51.;
const HEADER_HEIGHT: f32 = 56.;
const SEARCH_HEIGHT: f32 = 48.;
const FOOTER_HEIGHT: f32 = 36.;
const LIST_PADDING: f32 = 8.;

pub(crate) fn popup_size(count: usize) -> Size<Pixels> {
    let chrome = HEADER_HEIGHT + SEARCH_HEIGHT + FOOTER_HEIGHT + 2. * LIST_PADDING + 2.;
    let height = chrome + ROW_HEIGHT * count.clamp(2, 6) as f32;
    size(px(455.), px(height))
}

struct Connection {
    id: String,
    name: String,
    connection_id: String,
    environment: String,
    account_fields: [String; 3],
    group_name: String,
    description: String,
    account: String,
    needs_info: bool,
}

struct ConnectionSnapshot {
    id: String,
    name: String,
    connection_id: String,
    environment: String,
    account_fields: [String; 3],
    group_name: String,
    description: String,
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
        let archived = archived_group_ids(&store.groups);
        store
            .credentials
            .iter()
            .filter(|item| {
                !hidden.contains(item.id.as_str()) && !is_archived_connection(item, &archived)
            })
            .map(|item| ConnectionSnapshot {
                id: item.id.clone(),
                name: item
                    .display_name
                    .as_ref()
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or(&item.connection_id)
                    .clone(),
                connection_id: item.connection_id.clone(),
                environment: item.environment.clone(),
                account_fields: [
                    item.system_id.clone(),
                    item.client.clone(),
                    item.username.clone(),
                ],
                group_name: sap_backend::storage::business_group(&store.groups, item.group_id.as_deref())
                    .map(|group| group.group_name.clone())
                    .unwrap_or_default(),
                description: item.description.clone(),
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
                connection_id: snapshot.connection_id,
                environment: snapshot.environment,
                account_fields: snapshot.account_fields,
                group_name: snapshot.group_name,
                description: snapshot.description,
                account,
                needs_info: snapshot.needs_info,
            }
        })
        .collect())
}

/// 子序列模糊匹配评分（None = 不匹配，分数越高越好）
/// 打分：文本开头命中 +16，词首（分隔符后）+10，连续命中 +8，基础 +1；越靠前额外微加分
fn fuzzy_score(query: &[char], text: &str) -> Option<i64> {
    if query.is_empty() {
        return Some(0);
    }

    let mut chars = text.chars().enumerate();
    let mut score: i64 = 0;
    let mut prev_char = None;
    let mut prev_match = None;

    for qc in query {
        let (j, ch) = chars.find(|&(_, ch)| {
            if ch.eq_ignore_ascii_case(qc) {
                return true;
            }
            prev_char = Some(ch);
            false
        })?;
        score += 1;
        if j == 0 {
            score += 16;
        } else if matches!(prev_char, Some(' ' | '-' | '_' | '/' | '.')) {
            score += 10;
        }
        if let Some(p) = prev_match {
            if j == p + 1 {
                score += 8;
            }
        } else {
            // 首个字符命中位置越靠前越好
            score += 1 + chars.clone().take(19).count() as i64;
        }
        prev_match = Some(j);
        prev_char = Some(ch);
    }
    Some(score)
}

/// 每个词取各字段中的最高分，所有词均命中才保留。显示名放在首位，权重略高。
fn search_score(terms: &[Vec<char>], fields: &[&str]) -> Option<i64> {
    terms.iter().try_fold(0, |total, term| {
        let best = fields
            .iter()
            .enumerate()
            .filter(|(_, field)| !field.is_empty())
            .filter_map(|(i, field)| {
                fuzzy_score(term, field).map(|s| s + if i == 0 { 4 } else { 0 })
            })
            .max()?;
        Some(total + best)
    })
}

fn matching_connections(connections: &[Connection], terms: &[Vec<char>]) -> Vec<usize> {
    if terms.is_empty() {
        return (0..connections.len()).collect();
    }
    let mut scored: Vec<_> = connections
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let [system, client, username] = &item.account_fields;
            let fields = [
                item.name.as_str(),
                item.connection_id.as_str(),
                system.as_str(),
                client.as_str(),
                username.as_str(),
                item.group_name.as_str(),
                item.description.as_str(),
                item.environment.as_str(),
                credential_card::env_label(&item.environment).unwrap_or_else(|| t("未分类")),
            ];
            search_score(terms, &fields).map(|score| (index, score))
        })
        .collect();
    scored.sort_by_key(|&(_, score)| Reverse(score));
    scored.into_iter().map(|(index, _)| index).collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Placement {
    Workspace,
    Popup,
}

pub(super) struct QuickLogin {
    placement: Placement,
    page: WeakEntity<MainPage>,
    connections: Vec<Connection>,
    search_input: Entity<InputState>,
    searching: bool,
    matched: Vec<usize>,
    selected: Option<usize>,
    submitting: bool,
    focus: FocusHandle,
    scroll: UniformListScrollHandle,
    _search_subscription: Subscription,
    _key_interceptor: Subscription,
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

    let bounds = Bounds::centered(None, popup_size(connections.len()), cx);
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
        let view = cx.new(|cx| QuickLogin::new(page, connections, Placement::Popup, window, cx));
        cx.new(|cx| Root::new(view, window, cx))
    }) {
        Ok(handle) => cx.set_global(QuickLoginWindow(Some(handle))),
        Err(error) => show_open_error(main, cx, error.to_string()),
    }
}

pub(super) fn show_open_error(window: &mut Window, cx: &mut App, message: String) {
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

pub(super) fn close_popup(cx: &mut App) {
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
    pub(super) fn workspace(
        page: WeakEntity<MainPage>,
        window: &mut Window,
        cx: &mut App,
    ) -> Result<Entity<Self>, String> {
        let connections = load_connections(&AppState::global(cx).store)?;
        Ok(cx.new(|cx| Self::new(page, connections, Placement::Workspace, window, cx)))
    }

    pub(super) fn search_focus(&self, cx: &App) -> FocusHandle {
        self.search_input.read(cx).focus_handle(cx)
    }

    #[cfg(all(test, debug_assertions))]
    pub(super) fn test_search(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search_input.update(cx, |input, cx| input.set_value(query.to_owned(), window, cx));
        self.update_matches(query, cx);
    }

    #[cfg(all(test, debug_assertions))]
    pub(super) fn test_idle_with_search(&self, query: &str, cx: &App) -> bool {
        !self.submitting && self.search_input.read(cx).value().as_str() == query
    }

    pub(super) fn connection_count(&self) -> usize {
        self.connections.len()
    }

    pub(super) fn refresh_connections(&mut self, cx: &mut Context<Self>) {
        if let Ok(connections) = load_connections(&AppState::global(cx).store) {
            self.connections = connections;
            let value = self.search_input.read(cx).value();
            self.update_matches(value.as_str(), cx);
        }
    }

    fn new(
        page: WeakEntity<MainPage>,
        connections: Vec<Connection>,
        placement: Placement,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("搜索系统、集团或账号")));
        if placement == Placement::Popup {
            search_input.update(cx, |input, cx| input.focus(window, cx));
        }
        let search_subscription =
            cx.subscribe_in(&search_input, window, |this, input, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let value = input.read(cx).value();
                    this.update_matches(value.as_str(), cx);
                }
            });

        // Input 的导航 action 优先于祖先元素的按键回调，先在当前快速登录视图的焦点范围拦截。
        let weak = cx.weak_entity();
        let owner = window.window_handle().window_id();
        let key_interceptor = cx.intercept_keystrokes(move |event, window, cx| {
            let key = event.keystroke.key.as_str();
            let mods = event.keystroke.modifiers;
            if window.window_handle().window_id() != owner
                || (key == "escape" && placement != Placement::Popup)
                || !matches!(key, "escape" | "enter" | "up" | "down")
                || (mods.control || mods.alt || mods.platform || mods.shift)
                || window.has_active_dialog(cx)
            {
                return;
            }
            let Some(view) = weak.upgrade() else { return };
            if !view.read(cx).focus.contains_focused(window, cx) {
                return;
            }
            view.update(cx, |this, cx| {
                if !this.is_composing(window, cx) {
                    this.on_key(key, window, cx);
                    cx.stop_propagation();
                }
            });
        });

        Self {
            placement,
            page,
            matched: matching_connections(&connections, &[]),
            connections,
            search_input,
            searching: false,
            selected: None,
            submitting: false,
            focus: cx.focus_handle(),
            scroll: UniformListScrollHandle::new(),
            _search_subscription: search_subscription,
            _key_interceptor: key_interceptor,
        }
    }

    fn update_matches(&mut self, value: &str, cx: &mut Context<Self>) {
        let terms: Vec<Vec<char>> = value
            .split_whitespace()
            .map(|word| word.chars().collect())
            .collect();
        self.searching = !terms.is_empty();
        self.matched = matching_connections(&self.connections, &terms);
        self.selected = (self.searching && !self.matched.is_empty()).then_some(0);
        if !self.matched.is_empty() {
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        cx.notify();
    }

    fn is_composing(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.search_input.update(cx, |input, cx| {
            input.marked_text_range(window, cx).is_some()
        })
    }

    fn login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submitting || window.has_active_dialog(cx) || self.is_composing(window, cx) {
            return;
        }
        let Some(&index) = self.selected.and_then(|index| self.matched.get(index)) else {
            return;
        };
        let Some(page) = self.page.upgrade() else {
            if self.placement == Placement::Popup {
                window.remove_window();
            }
            return;
        };
        let id = self.connections[index].id.clone();
        let weak = cx.weak_entity();
        let placement = self.placement;
        self.submitting = page.update(cx, |page, cx| {
            page.login_with_completion(id, window, cx, move |success, window, cx| {
                if success && placement == Placement::Popup {
                    window.remove_window();
                } else if let Some(view) = weak.upgrade() {
                    view.update(cx, |view, cx| {
                        view.submitting = false;
                        if success {
                            view.refresh_connections(cx);
                        }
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

    fn on_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        match key {
            "escape" if self.placement == Placement::Popup => window.remove_window(),
            _ if self.submitting => return,
            "enter" => self.login(window, cx),
            "up" | "down" if !self.matched.is_empty() => {
                let index = match (self.selected, key) {
                    (Some(index), "up") => index.saturating_sub(1),
                    (Some(index), _) => (index + 1).min(self.matched.len() - 1),
                    (None, _) => 0,
                };
                self.selected = Some(index);
                self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
                cx.notify();
            }
            _ => {}
        }
    }

    fn row(&self, index: usize, view: WeakEntity<Self>, cx: &App) -> AnyElement {
        let item = &self.connections[self.matched[index]];
        let selected = self.selected == Some(index);
        let (env_bg, env_fg) = tokens::env_soft_colors(&item.environment, cx);
        h_flex()
            .id(SharedString::from(item.id.clone()))
            .debug_selector(|| "quick-login-connection".into())
            .w_full()
            .h(px(ROW_HEIGHT))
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
                    this.search_input
                        .update(cx, |input, cx| input.focus(window, cx));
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
    use super::{load_connections, matching_connections, Connection, MainPage, QuickLogin};
    use crate::state::AppState;
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{
        AppContext as _, EntityInputHandler as _, Focusable as _, KeyDownEvent, Keystroke,
        Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, PlatformInput, TestAppContext,
        TestDispatcher,
    };
    use sap_backend::models::{Credential, Group};
    use std::sync::Mutex;

    #[test]
    fn quick_login_completion_targets_only_the_originating_popup() {
        for (fail, reopen) in [(false, false), (true, false), (false, true)] {
            let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
            cx.update(|cx| {
                gpui_kit::init(cx);
                AppState::init(cx);
                let financial = Credential {
                    id: "fixture".into(),
                    connection_id: "DEMO".into(),
                    display_name: Some("财务".into()),
                    username: "DEMO_USER".into(),
                    client: "100".into(),
                    language: "ZH".into(),
                    snc_enabled: true,
                    snc_sso: true,
                    ..Default::default()
                };
                let mut other_client = financial.clone();
                other_client.id = "other-client".into();
                other_client.client = "200".into();
                AppState::global(cx).store.lock().credentials = vec![financial, other_client];
            });
            let mut page = None;
            let main = cx.add_window(|window, cx| {
                let entity = cx.new(|cx| {
                    MainPage::new(
                        super::super::MasterSecret::new("fixture".into()),
                        window,
                        cx,
                    )
                });
                page = Some(entity.clone());
                Root::new(entity, window, cx)
            });
            let page = page.unwrap();
            page.update(&mut cx, |page, _| {
                page.simulated_launch = Some(if fail {
                    Err(sap_backend::commands::CommandError::External(
                        "offline".into(),
                    ))
                } else {
                    Ok(())
                });
            });
            let open = |cx: &mut TestAppContext| {
                main.update(cx, |_, window, cx| {
                    super::open(page.downgrade(), window, cx);
                    cx.global::<super::QuickLoginWindow>().0.unwrap()
                })
                .unwrap()
            };
            let popup = open(&mut cx);
            cx.run_until_parked();
            let view = popup
                .update(&mut cx, |root, _, _| {
                    root.view().clone().downcast::<QuickLogin>().unwrap()
                })
                .unwrap();
            let search_input = cx.update(|cx| view.read(cx).search_input.clone());
            // The IME commits separately. dispatch_keystroke synthesizes a newline
            // for an unconsumed Enter, which would replace and clear the marked text.
            let dispatch = |cx: &mut TestAppContext, key| {
                cx.update_window(popup.into(), |_, window, cx| {
                    window.dispatch_event(
                        PlatformInput::KeyDown(KeyDownEvent {
                            keystroke: Keystroke::parse(key).unwrap(),
                            is_held: false,
                            prefer_character_input: false,
                        }),
                        cx,
                    );
                })
                .unwrap();
            };
            dispatch(&mut cx, "enter");
            assert!(!cx.update(|cx| page.read(cx).is_logging_in()));
            popup
                .update(&mut cx, |_, window, cx| {
                    assert!(search_input.read(cx).focus_handle(cx).is_focused(window));
                    search_input.update(cx, |input, cx| {
                        input.replace_text_in_range(None, "财务 ", window, cx);
                    });
                })
                .unwrap();
            assert_eq!(cx.update(|cx| view.read(cx).matched.len()), 2);
            popup
                .update(&mut cx, |_, window, cx| {
                    search_input.update(cx, |input, cx| {
                        input.replace_and_mark_text_in_range(None, "100", None, window, cx);
                    });
                })
                .unwrap();
            dispatch(&mut cx, "down");
            assert_eq!(cx.update(|cx| view.read(cx).selected), Some(0));
            dispatch(&mut cx, "enter");
            assert!(
                popup.root(&mut cx).is_ok(),
                "IME Enter must leave the popup open"
            );
            assert!(!cx.update(|cx| page.read(cx).is_logging_in()));
            popup
                .update(&mut cx, |_, window, cx| {
                    search_input.update(cx, |input, cx| {
                        assert!(input.marked_text_range(window, cx).is_some());
                        input.replace_text_in_range(None, "100", window, cx);
                    });
                })
                .unwrap();
            assert_eq!(cx.update(|cx| view.read(cx).matched.len()), 1);
            dispatch(&mut cx, "shift-enter");
            assert!(!cx.update(|cx| page.read(cx).is_logging_in()));
            dispatch(&mut cx, "enter");
            assert!(cx.update(|cx| page.read(cx).is_logging_in()));
            let current = if reopen {
                dispatch(&mut cx, "escape");
                assert!(popup.root(&mut cx).is_err());
                open(&mut cx)
            } else {
                popup
            };
            cx.run_until_parked();
            assert!(main.root(&mut cx).is_ok());
            assert!(!cx.update(|cx| page.read(cx).is_logging_in()));
            assert_eq!(current.root(&mut cx).is_ok(), fail || reopen);
            if fail {
                cx.update(|cx| {
                    assert_eq!(search_input.read(cx).value().as_str(), "财务 100");
                    assert_eq!(view.read(cx).selected, Some(0));
                });
                gpui_kit::AnyWindowHandle::from(current)
                    .update(&mut cx, |_, window, cx| {
                        assert!(window.has_active_dialog(cx));
                        window.close_dialog(cx);
                    })
                    .unwrap();
                cx.simulate_keystrokes(current.into(), "escape");
                assert!(current.root(&mut cx).is_err());
            }
        }
    }

    #[test]
    fn quick_login_snapshot_filters_hidden_and_archived_connections_and_preserves_sort_order() {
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
        store.groups.push(Group {
            id: "archived".into(),
            group_name: "Archived".into(),
            entries: Vec::new(),
            is_system: false,
            is_default: false,
            archived: true,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        });
        let mut archived = credential("archived-connection", true, 6, Some(3));
        archived.group_id = Some("archived".into());
        store.credentials = vec![
            credential("tied-first", false, 3, Some(1)),
            credential("recent", false, 3, Some(2)),
            credential("pinned", false, 0, None),
            credential("frequent", false, 4, None),
            credential("favorite", true, 0, None),
            credential("tied-second", false, 3, Some(1)),
            credential("pinned-favorite", true, 0, None),
            credential("hidden", true, 5, None),
            archived,
        ];
        store.settings.pinned_credential_ids = vec![
            "pinned".into(),
            "hidden".into(),
            "pinned-favorite".into(),
            "archived-connection".into(),
        ];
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
    fn quick_login_search_matches_terms_across_fields_and_preserves_ties() {
        let mut store = sap_backend::storage::create_empty_store();
        let financial = Credential {
            id: "financial".into(),
            display_name: Some("财务中心".into()),
            connection_id: "ERP Central".into(),
            system_id: "PRD".into(),
            client: "800".into(),
            username: "DEMO_USER".into(),
            environment: "production".into(),
            group_id: Some("finance-team".into()),
            description: "月结验证".into(),
            ..Default::default()
        };
        store.groups.push(Group {
            id: "finance-team".into(),
            group_name: "共享服务".into(),
            entries: Vec::new(),
            is_system: false,
            is_default: false,
            archived: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        });
        let mut other_client = financial.clone();
        other_client.id = "other-client".into();
        other_client.client = "100".into();
        let mut pinned = financial.clone();
        pinned.id = "pinned-financial".into();
        store.settings.pinned_credential_ids = vec![pinned.id.clone()];
        store.credentials = vec![other_client, financial, pinned];
        let connections = load_connections(&Mutex::new(store)).unwrap();
        let ids_for = |query: &str| {
            let terms: Vec<Vec<char>> = query
                .split_whitespace()
                .map(|word| word.chars().collect())
                .collect();
            matching_connections(&connections, &terms)
                .into_iter()
                .map(|i| connections[i].id.as_str())
                .collect::<Vec<_>>()
        };
        assert_eq!(
            ids_for(" "),
            ["pinned-financial", "other-client", "financial"]
        );
        assert_eq!(
            ids_for("财务  800 erp prd demo prod"),
            ["pinned-financial", "financial"]
        );
        assert!(ids_for("财务 999").is_empty());
        assert_eq!(ids_for("共享 月结 800"), ["pinned-financial", "financial"]);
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
            let view = cx.new(|cx| {
                QuickLogin::new(
                    page.downgrade(),
                    vec![Connection {
                        id: "quick-login-fixture".into(),
                        name: "示例 SAP 连接".into(),
                        connection_id: "DEMO".into(),
                        account: "DEV · 100 · DEMO_USER".into(),
                        account_fields: ["DEV".into(), "100".into(), "DEMO_USER".into()],
                        environment: "development".into(),
                        group_name: String::new(),
                        description: String::new(),
                        needs_info: true,
                    }],
                    super::Placement::Popup,
                    window,
                    cx,
                )
            });
            views = Some((page, view.clone()));
            Root::new(view, window, cx)
        });
        let (_page, view) = views.unwrap();
        let size = super::popup_size(2);
        assert!(size.height < super::popup_size(6).height);
        assert_eq!(super::popup_size(6), super::popup_size(100));
        cx.simulate_resize(size);
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let row = cx
            .debug_bounds("quick-login-connection")
            .expect("first row painted");
        assert!(row.size.width >= size.width - gpui_kit::px(20.));
        assert!((row.left() - (size.width - row.right())).abs() <= gpui_kit::px(1.));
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
        let count = self.matched.len();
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
            .bg(cx.theme().popover)
            .text_color(cx.theme().foreground)
            .border_1()
            .border_color(cx.theme().border)
            .when(self.placement == Placement::Popup, |root| root.child(
                h_flex()
                    .flex_none()
                    .px_4()
                    .h(px(HEADER_HEIGHT))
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
                            .on_click(cx.listener(|_, _, window, cx| {
                                if !window.has_active_dialog(cx) {
                                    window.remove_window();
                                }
                            })),
                    ),
            ))
            .child(
                h_flex().flex_none().h(px(SEARCH_HEIGHT)).px_4().child(
                    Input::new(&self.search_input)
                        .prefix(Icon::new(IconName::Search).size_4())
                        .cleanable(true)
                        .disabled(self.submitting),
                ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .p(px(LIST_PADDING))
                    .when(count > 0, |body| {
                        body.relative().vertical_scrollbar(&self.scroll).child(list)
                    })
                    .when(count == 0, |body| {
                        body.items_center()
                            .justify_center()
                            .gap_2()
                            .child(div().text_size(px(tokens::TS_LG)).child(if self.searching {
                                t("未找到匹配的连接")
                            } else {
                                t("暂无可显示的连接")
                            }))
                            .child(
                                div()
                                    .text_size(px(tokens::TS_BASE))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(if self.searching {
                                        t("试试更换或清空搜索关键词")
                                    } else {
                                        t("请在连接管理中添加连接，或将已有连接设为在快速登录中显示。")
                                    }),
                            )
                    }),
            )
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .px_4()
                    .h(px(FOOTER_HEIGHT))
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
