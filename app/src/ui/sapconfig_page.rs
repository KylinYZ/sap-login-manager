//! Preview portable SAP connection definitions before saving them locally.
use std::collections::HashMap;
use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
};
use gpui_kit::*;
use sap_backend::sapconfig::{self, PreviewRow, Status};

use super::i18n::{t, tf};
use super::main_page::MainPage;
use super::{show_operation_error, SapApp};
use crate::state::AppState;

#[derive(Default)]
struct FileDialogState(bool);

impl Global for FileDialogState {}

fn begin_file_operation(cx: &mut App) -> bool {
    let busy = cx.default_global::<FileDialogState>();
    if busy.0 {
        return false;
    }
    busy.0 = true;
    true
}

pub(super) fn pick_and_open(window: &mut Window, cx: &mut App) {
    let Some(app) = AppState::global(cx).weak_app.clone() else {
        return;
    };
    if !begin_file_operation(cx) {
        return;
    }
    let store = AppState::global(cx).store.clone();
    window
        .spawn(cx, async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("SAP connection configuration", &["sapconfig"])
                        .pick_file()
                    else {
                        return Ok(None);
                    };
                    let bundle = sapconfig::read(&path)?;
                    let rows = sapconfig::preview(&store, &bundle, &HashMap::new())?;
                    Ok::<_, sap_backend::commands::CommandError>(Some((path, rows)))
                })
                .await;
            let _ = cx.update(|window, cx| {
                cx.default_global::<FileDialogState>().0 = false;
                let Some(app) = app.upgrade() else {
                    return;
                };
                match result {
                    Ok(Some((path, rows))) => {
                        app.update(cx, |app, cx| {
                            let Some(main) = app.main_page.as_ref().map(Entity::downgrade) else {
                                return;
                            };
                            let weak = cx.entity().downgrade();
                            let source = ConfigSource::File(file_name(&path).to_owned());
                            let page = cx.new(|cx| {
                                SapConfigImportPage::new(source, rows, main, weak, window, cx)
                            });
                            app.open_panel(
                                t("连接配置导入预览"),
                                "sapconfig",
                                page.into(),
                                window,
                                cx,
                            );
                        });
                    }
                    Ok(None) => {}
                    Err(error) if app.read(cx).main_page.is_some() => show_operation_error(
                        window,
                        cx,
                        t("连接配置读取失败"),
                        error.to_string(),
                        t("请核对文件格式后重新选择。"),
                    ),
                    Err(_) => {}
                }
            });
        })
        .detach();
}

pub(super) fn export_ids(ids: Vec<String>, window: &mut Window, cx: &mut App) {
    if ids.is_empty() || !begin_file_operation(cx) {
        return;
    }
    let store = AppState::global(cx).store.clone();
    window
        .spawn(cx, async move |cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let bundle = sapconfig::export_data(&store, &ids)?;
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("SAP connection configuration", &["sapconfig"])
                        .set_file_name("sap-connections.sapconfig")
                        .save_file()
                    else {
                        return Ok(None);
                    };
                    let path = if path.extension().is_none() {
                        path.with_extension("sapconfig")
                    } else {
                        path
                    };
                    sapconfig::write_new(&path, &bundle)?;
                    Ok::<_, sap_backend::commands::CommandError>(Some(path))
                })
                .await;
            let _ = cx.update(|window, cx| {
                cx.default_global::<FileDialogState>().0 = false;
                match result {
                    Ok(Some(path)) => window
                        .push_notification(tf("已导出连接配置 {file}", &[file_name(&path)]), cx),
                    Ok(None) => {}
                    Err(error) => show_operation_error(
                        window,
                        cx,
                        t("连接配置导出失败"),
                        error.to_string(),
                        t("请检查连接配置，或改用可写入的新文件名再试。"),
                    ),
                }
            });
        })
        .detach();
}

fn file_name(path: &Path) -> &str {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(".sapconfig")
}

struct ImportRow {
    entry: PreviewRow,
    selected: bool,
    client: Option<Entity<InputState>>,
}

impl ImportRow {
    fn can_select(&self) -> bool {
        self.entry.status.can_apply()
    }

    fn status_label(&self) -> &'static str {
        match self.entry.status {
            Status::New => t("可新增"),
            Status::Update { .. } => t("可更新名称"),
            Status::RouteUpdate { .. } => t("目标有变更"),
            Status::Identical => t("已存在"),
            Status::Conflict { .. } => t("目标冲突"),
        }
    }

    fn note(&self) -> Option<String> {
        match &self.entry.status {
            Status::Update { previous_name, .. } => Some(tf("本机名称 {name}", &[previous_name])),
            Status::RouteUpdate { previous, .. } => Some(tf(
                "本机目标 {target}",
                &[&Self::route_summary(previous, None)],
            )),
            Status::Conflict { previous_target } => {
                Some(tf("本机目标 {target}", &[previous_target]))
            }
            _ => self
                .entry
                .connection
                .gui_version
                .as_deref()
                .filter(|version| *version != "auto" && self.entry.gui_path.is_none())
                .map(|version| tf("SAP GUI {version} 待在本机指定", &[version])),
        }
    }

    fn route_summary(connection: &sapconfig::Connection, previous_client: Option<&str>) -> String {
        let client = connection
            .client
            .as_deref()
            .or(previous_client)
            .unwrap_or("—");
        format!(
            "{} · {} · SAProuter {}",
            connection.target_summary(),
            tf("集团 {client}", &[client]),
            connection.router_summary()
        )
    }
}

pub(super) enum ConfigSource {
    File(String),
    Subscription(String),
}

pub(super) struct SapConfigImportPage {
    rows: Vec<ImportRow>,
    source: ConfigSource,
    main: WeakEntity<MainPage>,
    app: WeakEntity<SapApp>,
    scroll: ScrollHandle,
    committing: bool,
}

impl SapConfigImportPage {
    pub(super) fn new(
        source: ConfigSource,
        preview: Vec<PreviewRow>,
        main: WeakEntity<MainPage>,
        app: WeakEntity<SapApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let rows = preview
            .into_iter()
            .map(|entry| {
                let selected = matches!(entry.status, Status::New);
                let client = (selected && entry.connection.client.is_none())
                    .then(|| cx.new(|cx| InputState::new(window, cx).placeholder("030")));
                ImportRow {
                    entry,
                    selected,
                    client,
                }
            })
            .collect();
        Self {
            rows,
            source,
            main,
            app,
            scroll: ScrollHandle::new(),
            committing: false,
        }
    }

    pub(super) fn is_committing(&self) -> bool {
        self.committing
    }

    fn apply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.committing {
            return;
        }
        let mut selected = Vec::new();
        for row in self
            .rows
            .iter()
            .filter(|row| row.selected && row.can_select())
        {
            let mut preview = row.entry.clone();
            if let Some(input) = &row.client {
                let value = input.read(cx).value().trim().to_owned();
                if value.len() != 3 || !value.bytes().all(|digit| digit.is_ascii_digit()) {
                    show_operation_error(
                        window,
                        cx,
                        t("请补填集团"),
                        tf(
                            "请为 {name} 输入三位集团编号。",
                            &[&preview.connection.name],
                        ),
                        t("例如 000 或 030，也可取消勾选后稍后导入该连接。"),
                    );
                    return;
                }
                preview.connection.client = Some(value);
            }
            selected.push(preview);
        }
        if selected.is_empty() {
            return;
        }
        self.committing = true;
        cx.notify();
        let store = AppState::global(cx).store.clone();
        let subscription = match &self.source {
            ConfigSource::File(_) => None,
            ConfigSource::Subscription(url) => Some(url.clone()),
        };
        let is_subscription = subscription.is_some();
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    if let Some(url) = subscription {
                        sapconfig::apply_subscription(&store, &selected, &url)
                    } else {
                        sapconfig::apply(&store, &selected)
                    }
                })
                .await;
            let _ = this.update_in(window, |page, window, cx| {
                page.committing = false;
                cx.notify();
                match result {
                    Ok(outcome) => {
                        if let Some(main) = page.main.upgrade() {
                            main.update(cx, |main, cx| main.refresh(cx));
                        }
                        if let Some(app) = page.app.upgrade() {
                            app.update(cx, |app, cx| {
                                #[cfg(windows)]
                                if is_subscription {
                                    app.refresh_connection_update(cx);
                                }
                                app.close_panel_impl(cx);
                            });
                        }
                        window.push_notification(
                            tf(
                                if is_subscription {
                                    "已新增 {added} 条连接，已更新 {updated} 条连接"
                                } else {
                                    "已新增 {added} 条连接，已更新 {updated} 个名称"
                                },
                                &[&outcome.added.to_string(), &outcome.updated.to_string()],
                            ),
                            cx,
                        );
                    }
                    Err(error) => show_operation_error(
                        window,
                        cx,
                        t("连接配置导入失败"),
                        error.to_string(),
                        if is_subscription {
                            t("请按提示处理，或返回后重新检查连接更新。")
                        } else {
                            t("请检查提示后重试。已勾选的连接和集团输入仍保留。")
                        },
                    ),
                }
            });
        })
        .detach();
    }
}

impl Render for SapConfigImportPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.rows.iter().filter(|row| row.selected).count();
        let available = self.rows.iter().filter(|row| row.can_select()).count();
        let committing = self.committing;
        let subscription = matches!(self.source, ConfigSource::Subscription(_));
        let app = self.app.clone();
        let border = cx.theme().border;
        let subdued = cx.theme().muted_foreground;
        let rows = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let connection = &row.entry.connection;
                h_flex()
                    .id(("sapconfig-row", index))
                    .w_full()
                    .items_center()
                    .gap_3()
                    .px_2()
                    .py_2()
                    .border_b_1()
                    .border_color(border)
                    .child(
                        Checkbox::new(("sapconfig-check", index))
                            .checked(row.selected)
                            .disabled(committing || !row.can_select())
                            .on_click(cx.listener(move |page, checked: &bool, _, cx| {
                                if let Some(row) =
                                    page.rows.get_mut(index).filter(|row| row.can_select())
                                {
                                    row.selected = *checked;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_1()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(connection.name.clone()),
                            )
                            .child(div().text_size(px(12.)).text_color(subdued).child(format!(
                                "{}  ·  {}",
                                connection.system_id,
                                if let Status::RouteUpdate { previous, .. } = &row.entry.status {
                                    tf(
                                        "清单目标 {target}",
                                        &[&ImportRow::route_summary(
                                            connection,
                                            previous.client.as_deref(),
                                        )],
                                    )
                                } else {
                                    connection.target_summary()
                                }
                            )))
                            .children(row.note().map(|note| {
                                div().text_size(px(12.)).text_color(subdued).child(note)
                            })),
                    )
                    .child(
                        v_flex()
                            .w(px(82.))
                            .flex_none()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(subdued)
                                    .child(t("集团")),
                            )
                            .child(match &row.client {
                                Some(client) => Input::new(client)
                                    .small()
                                    .disabled(committing || !row.selected)
                                    .into_any_element(),
                                None => div()
                                    .child(
                                        connection.client.clone().unwrap_or_else(|| "—".to_owned()),
                                    )
                                    .into_any_element(),
                            }),
                    )
                    .child(
                        div()
                            .w(px(84.))
                            .flex_none()
                            .text_size(px(12.))
                            .child(row.status_label()),
                    )
            })
            .collect::<Vec<_>>();

        v_flex()
            .absolute()
            .inset_0()
            .p_4()
            .gap_3()
            .child(
                v_flex()
                    .flex_none()
                    .gap_1()
                    .child(div().truncate().font_weight(FontWeight::SEMIBOLD).child(
                        match &self.source {
                            ConfigSource::File(name) => name.clone(),
                            ConfigSource::Subscription(_) => t("订阅的连接清单").to_owned(),
                        },
                    ))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(subdued)
                            .child(if subscription {
                                t("请核对新旧目标，再勾选要应用的变更。")
                            } else {
                                t("请核对连接和集团。名称更新仅改显示名称，目标冲突项会跳过。")
                            }),
                    ),
            )
            .child(
                v_flex()
                    .id("sapconfig-scroll")
                    .flex_1()
                    .min_h_0()
                    .items_stretch()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(rows)
                    .vertical_scrollbar(&self.scroll),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .justify_between()
                    .child(div().text_size(px(12.)).text_color(subdued).child(tf(
                        "已选 {selected} / {available} 条可导入连接",
                        &[&selected.to_string(), &available.to_string()],
                    )))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .child(
                                Button::new("sapconfig-cancel")
                                    .label(t("取消"))
                                    .disabled(committing)
                                    .on_click(move |_, window, cx| {
                                        if let Some(app) = app.upgrade() {
                                            app.update(cx, |app, cx| {
                                                app.request_close_panel(window, cx)
                                            });
                                        }
                                    }),
                            )
                            .child(
                                Button::new("sapconfig-confirm")
                                    .primary()
                                    .disabled(selected == 0 || committing)
                                    .label(if committing {
                                        t("正在导入…")
                                    } else if subscription {
                                        t("应用连接更新")
                                    } else {
                                        t("确认导入")
                                    })
                                    .on_click(
                                        cx.listener(|page, _, window, cx| page.apply(window, cx)),
                                    ),
                            ),
                    ),
            )
    }
}
