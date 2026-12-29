//! 侧边栏的业务分组操作。
//!
//! 所有操作成功后通过 weak_main 刷新 MainPage 列表。

use super::i18n::{t, tf};
use chrono::Utc;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::*;

use sap_backend::commands::credentials as cred_cmd;
use sap_backend::models::Group;

use crate::state::AppState;

use super::main_page::MainPage;

/// 操作成功后刷新 MainPage
fn refresh_main(weak: &WeakEntity<MainPage>, cx: &mut App) {
    if let Some(page) = weak.upgrade() {
        page.update(cx, |t, cx| t.refresh(cx));
    }
}

/// 设为/取消默认分组（写入 settings.default_group 并持久化）。
/// 再次点击已默认的分组即取消（回到启动时打开全部分组）。
fn set_default_group(gid: &str, window: &mut Window, cx: &mut App) {
    let store = AppState::global(cx).store.clone();
    if let Err(e) = sap_backend::commands::settings::update_settings(&store, |settings| {
        settings.default_group = if settings.default_group == gid {
            String::new()
        } else {
            gid.to_string()
        };
    }) {
        super::show_operation_error(
            window,
            cx,
            t("保存设置失败"),
            e.to_string(),
            t("请根据提示排除问题后重试。"),
        );
        return;
    }
    window.refresh();
}

pub(super) fn group_menu_items(
    page: WeakEntity<MainPage>,
    id: String,
    name: String,
    count: usize,
    is_default: bool,
) -> [PopupMenuItem; 4] {
    let rename = {
        let (page, id, name) = (page.clone(), id.clone(), name.clone());
        PopupMenuItem::new(t("重命名分组")).on_click(move |_, window, cx| {
            open_rename_group_dialog(page.clone(), id.clone(), name.clone(), window, cx);
        })
    };
    let startup = {
        let id = id.clone();
        PopupMenuItem::new(if is_default {
            t("取消默认（启动时打开全部分组）")
        } else {
            t("设为默认分组")
        })
        .on_click(move |_, window, cx| set_default_group(&id, window, cx))
    };
    let archive = {
        let (page, id, name) = (page.clone(), id.clone(), name.clone());
        PopupMenuItem::new(t("归档分组")).on_click(move |_, window, cx| {
            if is_default {
                super::show_operation_error(
                    window,
                    cx,
                    t("归档失败"),
                    t("该分组是启动默认分组。").into(),
                    t("请先取消该分组的启动默认设置。"),
                );
            } else {
                open_archive_group_dialog(
                    page.clone(),
                    id.clone(),
                    name.clone(),
                    count,
                    window,
                    cx,
                );
            }
        })
    };
    let delete = PopupMenuItem::new(t("删除分组")).on_click(move |_, window, cx| {
        open_delete_group_dialog(page.clone(), id.clone(), name.clone(), count, window, cx);
    });
    [rename, startup, archive, delete]
}

pub(super) fn change_archive_state(
    weak_main: &WeakEntity<MainPage>,
    group_id: &str,
    archived: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let store = AppState::global(cx).store.clone();
    match cred_cmd::set_group_archived(&store, group_id, archived) {
        Ok(()) => {
            if archived {
                window.close_dialog(cx);
            }
            super::quick_login::close_popup(cx);
            refresh_main(weak_main, cx);
            window.refresh();
            window.push_notification(
                if archived {
                    t("分组已归档")
                } else {
                    t("分组已恢复")
                },
                cx,
            );
        }
        Err(error) => super::show_operation_error(
            window,
            cx,
            if archived {
                t("归档失败")
            } else {
                t("恢复失败")
            },
            error.to_string(),
            t("请根据提示排除问题后重试。"),
        ),
    }
}

fn open_archive_group_dialog(
    weak_main: WeakEntity<MainPage>,
    group_id: String,
    group_name: String,
    connection_count: usize,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let weak = weak_main.clone();
        let group_id = group_id.clone();
        let summary = tf(
            "归档分组「{name}」及其中的 {count} 个连接？",
            &[&group_name, &connection_count.to_string()],
        );
        dialog
            .title(t("归档分组"))
            .min_w(px(360.))
            .on_ok(|_, _, _| false)
            .content(move |content, _, cx| {
                content.child(
                    v_flex()
                        .gap_2()
                        .child(div().child(summary.clone()))
                        .child(div().text_color(cx.theme().muted_foreground).child(t(
                            "归档后，这些连接会从连接管理、快速登录、收藏和最近登录中收起。可在侧边栏的「已归档」恢复。",
                        ))),
                )
            })
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("gm-archive-cancel")
                            .ghost()
                            .label(t("取消"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("gm-archive-confirm")
                            .primary()
                            .label(t("归档"))
                            .on_click(move |_, window, cx| {
                                change_archive_state(&weak, &group_id, true, window, cx);
                            }),
                    ),
            )
    });
}

pub(super) fn open_create_group_dialog(
    weak_main: WeakEntity<MainPage>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    open_group_name_dialog(weak_main, None, window, cx)
}

fn open_rename_group_dialog(
    weak_main: WeakEntity<MainPage>,
    group_id: String,
    current_name: String,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    open_group_name_dialog(weak_main, Some((group_id, current_name)), window, cx)
}

fn open_group_name_dialog(
    weak_main: WeakEntity<MainPage>,
    group: Option<(String, String)>,
    window: &mut Window,
    cx: &mut App,
) -> Entity<InputState> {
    let renaming = group.is_some();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t("分组名称（如：A 事业部）"))
            .default_value(
                group
                    .as_ref()
                    .map(|(_, name)| name.clone())
                    .unwrap_or_default(),
            )
    });
    let field = input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let input = field.clone();
        let confirm_input = field.clone();
        let rename_id = group.as_ref().map(|(id, _)| id.clone());
        let weak = weak_main.clone();
        let submit = move |window: &mut Window, cx: &mut App| {
            let name = confirm_input.read(cx).value().trim().to_string();
            let store = AppState::global(cx).store.clone();
            let result = if name.is_empty() {
                Err(t("请输入分组名称").to_owned())
            } else if let Some(id) = &rename_id {
                cred_cmd::rename_group(&store, id.clone(), name)
                    .map(|_| t("分组已重命名"))
                    .map_err(|err| err.to_string())
            } else {
                let now = Utc::now();
                cred_cmd::add_group(
                    &store,
                    Group {
                        id: String::new(),
                        group_name: name,
                        entries: vec![],
                        is_system: false,
                        is_default: false,
                        archived: false,
                        created_at: now,
                        updated_at: now,
                    },
                )
                .map(|_| t("分组已创建"))
                .map_err(|err| err.to_string())
            };
            match result {
                Ok(message) => {
                    window.close_dialog(cx);
                    refresh_main(&weak, cx);
                    window.push_notification(message, cx);
                }
                Err(error) => super::show_operation_error(
                    window,
                    cx,
                    t("保存分组失败"),
                    error,
                    t("请根据提示排除问题后重试。"),
                ),
            }
        };
        let confirm = submit.clone();
        dialog
            .title(if renaming {
                t("重命名分组")
            } else {
                t("新建分组")
            })
            .min_w(px(340.))
            .on_ok(move |_, window, cx| {
                confirm(window, cx);
                false
            })
            .content(move |content, _, _| content.child(Input::new(&input)))
            .footer(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("group-name-cancel")
                            .ghost()
                            .label(t("取消"))
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("group-name-confirm")
                            .primary()
                            .label(if renaming { t("保存") } else { t("创建") })
                            .on_click(move |_, window, cx| submit(window, cx)),
                    ),
            )
    });
    let field = input.clone();
    window.defer(cx, move |window, cx| {
        field.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
    });
    input
}

/// 删除分组弹窗（move/delete 两模式 → delete_group_with_options）
/// 用两个独立按钮代替单选状态，避免引入未验证的中间状态 Entity
fn open_delete_group_dialog(
    weak_main: WeakEntity<MainPage>,
    group_id: String,
    group_name: String,
    entry_count: usize,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let gid_move = group_id.clone();
        let gid_del = group_id.clone();
        let gname = group_name.clone();
        let weak_move = weak_main.clone();
        let weak_del = weak_main.clone();
        dialog
            .title(t("删除分组"))
            .min_w(px(360.))
            .on_ok(|_, _, _| false)
            .content(move |content, _, cx| {
                let gname = gname.clone();
                let count = entry_count;
                let gid_move = gid_move.clone();
                let gid_del = gid_del.clone();
                let weak_move = weak_move.clone();
                let weak_del = weak_del.clone();
                content.child(
                    v_flex()
                        .gap_3()
                        .pb_2()
                        .child(
                            v_flex()
                                .gap_1()
                                .child(
                                    div().text_size(px(super::tokens::TS_MD)).child(tf(
                                        "确认删除分组「{gname}」？",
                                        &[&gname.to_string()],
                                    )),
                                )
                                .child(
                                    div()
                                        .text_size(px(super::tokens::TS_BASE))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(tf(
                                            "该分组下有 {count} 个凭据，请选择处理方式：",
                                            &[&count.to_string()],
                                        )),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_2()
                                .child(
                                    Button::new("del-mode-move")
                                        .primary()
                                        .icon(IconName::FolderInput)
                                        .label(tf(
                                            "移至未分组（保留 {count} 项凭据）",
                                            &[&count.to_string()],
                                        ))
                                        .w_full()
                                        .on_click(move |_, window, cx| {
                                            let store = AppState::global(cx).store.clone();
                                            match cred_cmd::delete_group_with_options(
                                                &store,
                                                gid_move.clone(),
                                                "move".to_string(),
                                            ) {
                                                Ok(()) => {
                                                    window.close_dialog(cx);
                                                    window.push_notification(
                                                        t("分组已删除，连接已移至未分组"),
                                                        cx,
                                                    );
                                                    refresh_main(&weak_move, cx);
                                                }
                                                Err(e) => {
                                                    super::show_operation_error(
                                                        window,
                                                        cx,
                                                        t("删除分组失败"),
                                                        e.to_string(),
                                                        t("请根据提示排除问题后重试。"),
                                                    );
                                                }
                                            }
                                        }),
                                )
                                .child(
                                    Button::new("del-mode-delete")
                                        .ghost()
                                        .danger()
                                        .icon(IconName::Trash)
                                        .label(tf(
                                            "同时删除 {count} 项凭据（不可恢复）",
                                            &[&count.to_string()],
                                        ))
                                        .w_full()
                                        .on_click(move |_, window, cx| {
                                            let store = AppState::global(cx).store.clone();
                                            match cred_cmd::delete_group_with_options(
                                                &store,
                                                gid_del.clone(),
                                                "delete".to_string(),
                                            ) {
                                                Ok(()) => {
                                                    window.close_dialog(cx);
                                                    window.push_notification(
                                                        t("分组及内部凭据已删除"),
                                                        cx,
                                                    );
                                                    refresh_main(&weak_del, cx);
                                                }
                                                Err(e) => {
                                                    super::show_operation_error(
                                                        window,
                                                        cx,
                                                        t("删除分组失败"),
                                                        e.to_string(),
                                                        t("请根据提示排除问题后重试。"),
                                                    );
                                                }
                                            }
                                        }),
                                ),
                        ),
                )
            })
    });
}
