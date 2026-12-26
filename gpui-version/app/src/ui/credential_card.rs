//! 系统连接列表行。保留双击、批量选择和右键操作。

use super::i18n::{t, tf};
use gpui_kit::assets::IconName;
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sap_backend::models::Credential;
use unicode_segmentation::UnicodeSegmentation as _;

use super::main_page::MainPage;
use super::tokens::env_soft_colors;

/// 环境标签文案（副标题 chip，颜色+文字双编码）；未分组不显示标签
pub fn env_label(env: &str) -> Option<&'static str> {
    match env {
        "production" => Some(t("生产")),
        "test" => Some(t("测试")),
        "development" => Some(t("开发")),
        "configuration" => Some(t("配置")),
        _ => None,
    }
}

/// 登录可用性：缺失信息提示（None = 可登录）
pub fn login_disabled_hint(cred: &Credential) -> Option<String> {
    let can_sso = cred.snc_enabled && cred.snc_sso;
    let mut missing: Vec<&str> = Vec::new();
    if cred.client.is_empty() {
        missing.push(t("客户端"));
    }
    if cred.language.is_empty() {
        missing.push(t("语言"));
    }
    if cred.username.is_empty() {
        missing.push(if cred.snc_enabled {
            t("SNC 账户")
        } else {
            t("用户名")
        });
    }
    let pw_missing = missing.is_empty()
        && !can_sso
        && !cred.username.is_empty()
        && cred.encrypted_password.is_empty();
    if !missing.is_empty() {
        return Some(tf(
            "缺少关键信息：{}",
            &[&(missing.join(t("、"))).to_string()],
        ));
    }
    if pw_missing {
        return Some(t("缺少密码").to_string());
    }
    None
}

/// 渲染单张凭据卡片
///
/// - `ix`：在当前过滤列表中的序号（仅作 Shift 范围选择基准；
///   元素身份一律用 cred.id——列表可重排，索引 id 会让 hover/元素状态错位）
/// - `compact`：紧凑模式（卡片高度 48px）
/// - `just_copied`：刚复制密码成功（操作区显示绿色 ✓，1.5s 后由主页面清除）
#[allow(clippy::too_many_arguments)] // 纯渲染组装函数，状态位逐项显式传参比聚合体可读
pub fn render_card(
    cred: &Credential,
    ix: usize,
    is_selected: bool,
    is_pinned: bool,
    wide: bool,
    compact: bool,
    just_copied: bool,
    // 正在登录的凭据 ID（匹配的卡片按钮显示「登录中…」并禁用）
    logging_in_id: Option<&str>,
    weak: &WeakEntity<MainPage>,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = cred.id.clone();
    let display_name = cred
        .display_name
        .clone()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cred.connection_id.clone());
    let shows_in_simple = !crate::state::AppState::global(cx)
        .store
        .lock()
        .settings
        .hidden_in_simple
        .contains(&cred.id);
    let hint = login_disabled_hint(cred);
    let login_disabled = hint.is_some();
    let is_logging = logging_in_id == Some(id.as_str());
    let is_fav = cred.is_favorite;
    let (avatar_bg, avatar_text_c) = env_soft_colors(&cred.environment, cx);
    let env_label_text = env_label(&cred.environment);
    let avatar_text: String = (if cred.system_id.is_empty() {
        display_name.clone()
    } else {
        cred.system_id.clone()
    })
    .chars()
    .take(3)
    .collect::<String>()
    .to_uppercase();

    let row_height = if compact { px(50.) } else { px(66.) };
    let hover_bg = cx.theme().secondary;

    let sel_bg = {
        let mut c = cx.theme().primary;
        // 0.08：与 SAP 导入列表选中行一致（审计 P1 收敛，激活胶囊保持 0.12）
        c.a = 0.08;
        c
    };
    // 按压反馈：底色向前景色混 5%（浅色主题压暗 / 深色主题微提亮，双主题自适应）。
    // 行级卡片用"压暗"而非 scale 缩放——整行缩放在列表里会显得抖动；
    // 按下变色 + 松开回弹是即时状态切换（无过渡动画），符合高频路径零动画原则。
    let press_overlay = {
        let mut c = cx.theme().foreground;
        c.a = 0.05;
        c
    };
    let pressed_bg = if is_selected {
        sel_bg.blend(press_overlay)
    } else {
        cx.theme().popover.blend(press_overlay)
    };

    let client = if cred.client.is_empty() {
        "—".into()
    } else {
        cred.client.clone()
    };
    let username = if cred.username.is_empty() {
        t("待补全").into()
    } else {
        cred.username.clone()
    };
    let gui = if cred
        .sap_gui_path
        .as_deref()
        .is_some_and(|path| !path.is_empty())
    {
        t("单独指定")
    } else {
        t("本机默认")
    };

    div()
        .id(format!("cred-card-{}", cred.id))
        .debug_selector(|| "full-connection-row".into())
        .w_full()
        .flex()
        .items_center()
        .relative()
        .overflow_hidden()
        .h(row_height)
        .px_3()
        .gap_2()
        .cursor_pointer()
        .border_b_1()
        .border_color(cx.theme().border)
        .when(is_selected, |this| this.bg(sel_bg))
        .when(!is_selected, |this| {
            this.bg(cx.theme().popover)
                .hover(move |style| style.bg(hover_bg))
        })
        // 按下反馈（active refinement 覆盖底色，松开自动回弹）
        .active(move |s| s.bg(pressed_bg))
        // v1.4.1：左缘环境色条废除（方角贴圆角容器裁出斜缺口；环境信息由
        // 头像浅底深字 + 环境标签承载，命令面板行改用色点）
        .on_click({
            let weak = weak.clone();
            let cred_id = id.clone();
            move |e: &ClickEvent, window, cx| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                let m = e.modifiers();
                if e.click_count() == 2 && !m.secondary() && !m.shift {
                    // 双击登录
                    page.update(cx, |p, cx| p.open_or_login(cred_id.clone(), window, cx));
                } else if m.secondary() {
                    // Ctrl 点选
                    page.update(cx, |p, cx| p.toggle_select(cred_id.clone(), ix, cx));
                } else if m.shift {
                    // Shift 范围选择
                    page.update(cx, |p, cx| p.select_range(ix, cx));
                }
            }
        })
        .context_menu({
            let weak = weak.clone();
            let id = id.clone();
            let fav_label: &'static str = if is_fav {
                t("取消收藏")
            } else {
                t("收藏")
            };
            let pin_label: &'static str = if is_pinned {
                t("取消置顶")
            } else {
                t("置顶")
            };
            move |menu, _, _| {
                let (w1, c1) = (weak.clone(), id.clone());
                let (w2, c2) = (weak.clone(), id.clone());
                let (w3, c3) = (weak.clone(), id.clone());
                let (w4, c4) = (weak.clone(), id.clone());
                let (w5, c5) = (weak.clone(), id.clone());
                let (w6, c6) = (weak.clone(), id.clone());
                let (w7, c7) = (weak.clone(), id.clone());
                menu.item(
                    PopupMenuItem::new(t("登录"))
                        .disabled(login_disabled || is_logging)
                        .on_click(move |_, window, cx| {
                            if let Some(page) = w1.upgrade() {
                                page.update(cx, |p, cx| p.login(c1.clone(), window, cx));
                            }
                        }),
                )
                .item(
                    PopupMenuItem::new(pin_label).on_click(move |_, window, cx| {
                        if let Some(page) = w2.upgrade() {
                            page.update(cx, |p, cx| p.toggle_pin(c2.clone(), window, cx));
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(fav_label).on_click(move |_, window, cx| {
                        if let Some(page) = w3.upgrade() {
                            page.update(cx, |p, cx| p.toggle_favorite(c3.clone(), window, cx));
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t("编辑")).on_click(move |_, window, cx| {
                        if let Some(page) = w4.upgrade() {
                            page.update(cx, |p, cx| p.open_edit(c4.clone(), window, cx));
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t("复制副本")).on_click(move |_, window, cx| {
                        if let Some(page) = w5.upgrade() {
                            page.update(cx, |p, cx| p.duplicate(c5.clone(), window, cx));
                        }
                    }),
                )
                .item(
                    PopupMenuItem::new(t("复制密码")).on_click(move |_, window, cx| {
                        if let Some(page) = w6.upgrade() {
                            page.update(cx, |p, cx| p.copy_password(c6.clone(), window, cx));
                        }
                    }),
                )
                .item(visibility_item(weak.clone(), id.clone(), shows_in_simple))
                .item(config_export_item(id.clone()))
                .separator()
                .item(
                    PopupMenuItem::new(t("删除")).on_click(move |_, _window, cx| {
                        if let Some(page) = w7.upgrade() {
                            // v5 Consider #19：改 UI 状态必须 notify，否则删除确认
                            // 弹窗可能不重绘（同类菜单项都在内部 refresh 里 notify）
                            page.update(cx, |p, cx| {
                                p.pending_delete_cred_id = Some(c7.clone());
                                cx.notify();
                            });
                        }
                    }),
                )
            }
        })
        // 批量选择入口始终可见。
        .child(
            h_flex()
                .flex_none()
                .w(px(CHECK_WIDTH))
                .items_center()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    Checkbox::new(format!("card-check-{id}"))
                        .accessibility_label(tf("选择 {name}", &[&display_name]))
                        .checked(is_selected)
                        .on_click({
                            let weak = weak.clone();
                            let id = id.clone();
                            move |checked, _, cx| {
                                cx.stop_propagation();
                                if let Some(page) = weak.upgrade() {
                                    page.update(cx, |p, cx| {
                                        if *checked {
                                            p.selected.insert(id.clone());
                                            p.last_selected_ix = Some(ix);
                                        } else {
                                            p.selected.remove(&id);
                                        }
                                        cx.notify();
                                    });
                                }
                            }
                        }),
                ),
        )
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .gap_2()
                .when(wide, |cell| {
                    cell.child(
                        h_flex()
                            .size_8()
                            .flex_none()
                            .justify_center()
                            .rounded(px(8.))
                            .bg(avatar_bg)
                            .child(system_avatar(cred, &display_name, px(16.), avatar_text_c)),
                    )
                })
                .child(
                    v_flex()
                        .min_w_0()
                        .gap(px(2.))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(display_name.clone()),
                        )
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .text_size(px(11.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(avatar_text),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .rounded(px(4.))
                                        .px_1()
                                        .bg(avatar_bg)
                                        .text_color(avatar_text_c)
                                        .child(env_label_text.unwrap_or_else(|| t("未分类"))),
                                ),
                        ),
                ),
        )
        .child(
            v_flex()
                .w(px(account_width(wide)))
                .flex_none()
                .min_w_0()
                .gap(px(2.))
                .child(
                    div()
                        .truncate()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .child(client),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(px(11.))
                        .text_color(cx.theme().muted_foreground)
                        .child(username),
                ),
        )
        .when(wide, |row| {
            row.child(
                div()
                    .w(px(GUI_WIDTH))
                    .flex_none()
                    .truncate()
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(gui),
            )
        })
        .child(
            h_flex()
                .w(px(SIMPLE_WIDTH))
                .flex_none()
                .justify_center()
                .child(
                    Switch::new(format!("simple-visibility-{id}"))
                        .small()
                        .checked(shows_in_simple)
                        .accessibility_label(tf("在精简模式显示 {name}", &[&display_name]))
                        .on_click({
                            let weak = weak.clone();
                            let id = id.clone();
                            move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(page) = weak.upgrade() {
                                    page.update(cx, |page, cx| {
                                        page.toggle_simple_visibility(id.clone(), window, cx)
                                    });
                                }
                            }
                        }),
                ),
        )
        // 登录与更多操作保持固定列宽。
        .child(
            h_flex()
                .flex_none()
                .w(px(ACTIONS_WIDTH))
                .justify_end()
                .items_center()
                .gap_1()
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                // 复制密码成功的原地反馈（toast 之外的克制提示）
                .when(just_copied, |this| {
                    this.child(
                        Icon::new(IconName::CircleCheck)
                            .size_4()
                            .flex_none()
                            .text_color(cx.theme().success),
                    )
                })
                // 登录与更多操作常显，鼠标和键盘都可以直接使用。
                .child(
                    h_flex()
                        .items_center()
                        .gap_3()
                        .child(
                            Button::new(format!("card-login-{id}"))
                                .outline()
                                .small()
                                .when(login_disabled, |btn| btn.text_color(cx.theme().warning))
                                .label(if is_logging {
                                    t("登录中…")
                                } else if login_disabled {
                                    t("补全")
                                } else {
                                    t("登录")
                                })
                                .disabled(is_logging)
                                .when_some(
                                    if login_disabled { hint.clone() } else { None },
                                    |this, h| this.tooltip(h),
                                )
                                .on_click({
                                    let weak = weak.clone();
                                    let cred_id = id.clone();
                                    move |_, window, cx| {
                                        cx.stop_propagation();
                                        if let Some(page) = weak.upgrade() {
                                            page.update(cx, |p, cx| {
                                                p.open_or_login(cred_id.clone(), window, cx)
                                            });
                                        }
                                    }
                                }),
                        )
                        .child(
                            Button::new(format!("card-more-{id}"))
                                .ghost()
                                .small()
                                .icon(IconName::EllipsisVertical)
                                .tooltip(t("更多操作"))
                                .dropdown_menu({
                                    let weak = weak.clone();
                                    let id = id.clone();
                                    move |menu, _, _| {
                                        let (w1, c1) = (weak.clone(), id.clone());
                                        let (w2, c2) = (weak.clone(), id.clone());
                                        let (w3, c3) = (weak.clone(), id.clone());
                                        menu.item(PopupMenuItem::new(t("编辑")).on_click(
                                            move |_, window, cx| {
                                                if let Some(page) = w1.upgrade() {
                                                    page.update(cx, |p, cx| {
                                                        p.open_edit(c1.clone(), window, cx)
                                                    });
                                                }
                                            },
                                        ))
                                        .item(PopupMenuItem::new(t("复制副本")).on_click(
                                            move |_, window, cx| {
                                                if let Some(page) = w2.upgrade() {
                                                    page.update(cx, |p, cx| {
                                                        p.duplicate(c2.clone(), window, cx)
                                                    });
                                                }
                                            },
                                        ))
                                        .item(PopupMenuItem::new(t("复制密码")).on_click(
                                            move |_, window, cx| {
                                                if let Some(page) = w3.upgrade() {
                                                    page.update(cx, |p, cx| {
                                                        p.copy_password(c3.clone(), window, cx)
                                                    });
                                                }
                                            },
                                        ))
                                        .item(config_export_item(id.clone()))
                                        .item(
                                            visibility_item(
                                                weak.clone(),
                                                id.clone(),
                                                shows_in_simple,
                                            ),
                                        )
                                    }
                                })
                                .anchor(Anchor::BottomRight),
                        ),
                ),
        )
}

pub(super) const CHECK_WIDTH: f32 = 22.;
pub(super) const GUI_WIDTH: f32 = 100.;
pub(super) const SIMPLE_WIDTH: f32 = 68.;
pub(super) const ACTIONS_WIDTH: f32 = 116.;

pub(super) fn account_width(wide: bool) -> f32 {
    if wide { 138. } else { 80. }
}

pub(super) fn custom_icon_character(value: &str) -> Option<&str> {
    let value = value.trim();
    if value.is_empty() || value.chars().any(char::is_control) {
        return None;
    }
    let mut characters = value.graphemes(true);
    let first = characters.next()?;
    characters.next().is_none().then_some(first)
}

fn system_avatar_character<'a>(cred: &'a Credential, display_name: &'a str) -> Option<&'a str> {
    cred.icon_character
        .as_deref()
        .and_then(custom_icon_character)
        .or_else(|| display_name.trim_start().graphemes(true).next())
}

pub(super) fn system_avatar(
    cred: &Credential,
    display_name: &str,
    size: Pixels,
    color: Hsla,
) -> AnyElement {
    if let Some(character) = system_avatar_character(cred, display_name) {
        return div()
            .text_size(size)
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(color)
            .child(character.to_owned())
            .into_any_element();
    }

    Icon::new(system_icon(&cred.environment))
        .with_size(size)
        .text_color(color)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::{custom_icon_character, system_avatar_character, Credential};

    #[test]
    fn system_avatar_character_uses_override_then_display_name() {
        let legacy: Credential = serde_json::from_str(r#"{"display_name":" 开发系统"}"#).unwrap();
        assert!(legacy.icon_character.is_none());
        let name = legacy.display_name.as_deref().unwrap();
        assert_eq!(system_avatar_character(&legacy, name), Some("开"));
        assert_eq!(system_avatar_character(&legacy, "QAS"), Some("Q"));
        assert_eq!(system_avatar_character(&legacy, "  "), None);

        let mut custom = Credential {
            icon_character: Some("测".into()),
            ..Default::default()
        };
        let json = serde_json::to_string(&custom).unwrap();
        let saved: Credential = serde_json::from_str(&json).unwrap();
        assert_eq!(system_avatar_character(&saved, "新名称"), Some("测"));
        custom.icon_character = None;
        assert_eq!(system_avatar_character(&custom, "新名称"), Some("新"));
        assert_eq!(custom_icon_character("AB"), None);
        assert_eq!(custom_icon_character(" é "), Some("é"));
    }
}

fn system_icon(environment: &str) -> IconName {
    match environment {
        "production" => IconName::Factory,
        "test" | "development" => IconName::Code,
        _ => IconName::Layers,
    }
}

pub(super) fn config_export_item(id: String) -> PopupMenuItem {
    PopupMenuItem::new(t("导出连接配置")).on_click(move |_, window, cx| {
        super::sapconfig_page::export_ids(vec![id.clone()], window, cx);
    })
}

fn visibility_item(weak: WeakEntity<MainPage>, id: String, visible: bool) -> PopupMenuItem {
    PopupMenuItem::new(if visible {
        t("在精简模式隐藏")
    } else {
        t("在精简模式显示")
    })
    .on_click(move |_, window, cx| {
        if let Some(page) = weak.upgrade() {
            page.update(cx, |p, cx| {
                p.toggle_simple_visibility(id.clone(), window, cx)
            });
        }
    })
}
