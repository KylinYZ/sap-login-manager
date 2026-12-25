//! Preview and confirm the SAP settings carried by selected Windows shortcuts.
use std::path::PathBuf;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
};
use gpui_kit::*;
use sap_backend::commands::sap::landscape_draft;
use sap_backend::models::{Credential, SapConnection};
use sap_backend::shortcut_import as shortcuts;

use super::i18n::{t, tf};
use super::main_page::MainPage;
use super::SapApp;
use crate::state::AppState;

struct ShortcutRow {
    file_name: String,
    parsed: Result<ShortcutDraft, String>,
}

struct ShortcutDraft {
    connection: Credential,
    client: Entity<InputState>,
    selected: bool,
    matched_logon: bool,
}

impl ShortcutDraft {
    fn collect(&self, cx: &App) -> Credential {
        let mut connection = self.connection.clone();
        connection.client = self.client.read(cx).value().trim().to_owned();
        connection
    }
}

fn localize_file_error(error: &str) -> String {
    match error {
        "请选择 Windows .lnk 快捷方式。" => t("请选择 Windows .lnk 快捷方式。").into(),
        "无法初始化 Windows 快捷方式读取。" => {
            t("无法初始化 Windows 快捷方式读取。").into()
        }
        "无法打开 Windows 快捷方式。" => t("无法打开 Windows 快捷方式。").into(),
        "快捷方式格式无法读取。" => t("快捷方式格式无法读取。").into(),
        "无法读取快捷方式文件。" => t("无法读取快捷方式文件。").into(),
        "无法读取快捷方式目标。" => t("无法读取快捷方式目标。").into(),
        "该快捷方式未指向 sapshcut.exe。" => t("该快捷方式未指向 sapshcut.exe。").into(),
        "无法读取快捷方式参数。" => t("无法读取快捷方式参数。").into(),
        "快捷方式参数过长。" => t("快捷方式参数过长。").into(),
        "快捷方式缺少系统标识或用户名。" => {
            t("快捷方式缺少系统标识或用户名。").into()
        }
        _ => error.to_owned(),
    }
}

fn enrich(draft: &mut Credential, connections: &[SapConnection]) -> bool {
    let mut matches = connections.iter().filter(|entry| {
        !entry.unresolved_reference
            && entry
                .system_id
                .as_deref()
                .is_some_and(|sid| sid.eq_ignore_ascii_case(&draft.system_id))
            && (draft.connection_id.is_empty()
                || entry.name.eq_ignore_ascii_case(&draft.connection_id))
    });
    if let Some(connection) = matches.next().filter(|_| matches.next().is_none()) {
        let mut resolved = landscape_draft(connection);
        resolved.client = std::mem::take(&mut draft.client);
        resolved.username = std::mem::take(&mut draft.username);
        resolved.language = std::mem::take(&mut draft.language);
        *draft = resolved;
        true
    } else {
        if draft.connection_id.is_empty() {
            draft.connection_id = draft.system_id.clone();
        }
        false
    }
}

pub(super) struct ShortcutImportPage {
    rows: Vec<ShortcutRow>,
    selected_count: usize,
    reading: bool,
    committing: bool,
    main_page: WeakEntity<MainPage>,
    app: WeakEntity<SapApp>,
}

impl ShortcutImportPage {
    pub(super) fn new(
        paths: Vec<PathBuf>,
        main_page: WeakEntity<MainPage>,
        app: WeakEntity<SapApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let selected_count = paths.len();
        let preview = crate::preview_mode().then(|| crate::data_dir().join("SAPUILandscape.xml"));
        cx.spawn_in(window, async move |this, window| {
            let read = window
                .background_executor()
                .spawn(async move {
                    let mut files = paths
                        .into_iter()
                        .map(|path| {
                            let file_name = path
                                .file_name()
                                .unwrap_or(path.as_os_str())
                                .to_string_lossy()
                                .into_owned();
                            (file_name, shortcuts::read_shortcut(&path))
                        })
                        .collect::<Vec<_>>();
                    if files.iter().all(|(_, result)| result.is_err()) {
                        return files
                            .into_iter()
                            .map(|(name, result)| (name, result.map(|draft| (draft, false))))
                            .collect::<Vec<_>>();
                    }
                    let connections = if let Some(preview) = preview {
                        sap_backend::sap_parser::scan_preview_landscape(&preview).0
                    } else {
                        sap_backend::commands::sap::get_sap_connections().unwrap_or_default()
                    };
                    files
                        .drain(..)
                        .map(|(name, result)| {
                            (
                                name,
                                result.map(|mut draft| {
                                    let matched_logon = enrich(&mut draft, &connections);
                                    (draft, matched_logon)
                                }),
                            )
                        })
                        .collect()
                })
                .await;
            let _ = this.update_in(window, |page: &mut Self, window, cx| {
                page.reading = false;
                page.rows = read
                    .into_iter()
                    .map(|(file_name, parsed)| ShortcutRow {
                        file_name,
                        parsed: parsed.map(|(connection, matched_logon)| {
                            let client = cx.new(|cx| {
                                InputState::new(window, cx)
                                    .placeholder("030")
                                    .default_value(connection.client.clone())
                            });
                            cx.subscribe_in(&client, window, |_, _, event, _, cx| {
                                if matches!(event, InputEvent::Change) {
                                    cx.notify();
                                }
                            })
                            .detach();
                            ShortcutDraft {
                                connection,
                                client,
                                selected: true,
                                matched_logon,
                            }
                        }),
                    })
                    .collect();
                let failures = page.rows.iter().filter(|row| row.parsed.is_err()).count();
                if failures > 0 {
                    super::show_operation_error(
                        window,
                        cx,
                        t("部分快捷方式无法读取"),
                        tf("有 {count} 个文件读取失败。", &[&failures.to_string()]),
                        t("请查看列表中的失败原因，再选择要导入的连接。"),
                    );
                }
                cx.notify();
            });
        })
        .detach();
        Self {
            rows: Vec::new(),
            selected_count,
            reading: true,
            committing: false,
            main_page,
            app,
        }
    }

    pub(super) fn is_committing(&self) -> bool {
        self.committing
    }

    fn to_import(&self, cx: &App) -> Vec<Credential> {
        self.rows
            .iter()
            .filter_map(|row| row.parsed.as_ref().ok())
            .filter(|draft| draft.selected)
            .map(|draft| draft.collect(cx))
            .collect()
    }

    fn confirm_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reading || self.committing {
            return;
        }
        let selected = self.to_import(cx);
        if selected.is_empty() {
            return;
        }
        if selected
            .iter()
            .any(|entry| !shortcuts::valid_client(&entry.client))
        {
            super::show_operation_error(
                window,
                cx,
                t("无法导入快捷方式"),
                t("集团必须是三位数字，例如 030。").into(),
                t("请补填已勾选连接的集团，或取消勾选相应条目。"),
            );
            return;
        }
        self.committing = true;
        cx.notify();
        let store = AppState::global(cx).store.clone();
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move { shortcuts::import_shortcuts(&store, selected) })
                .await;
            let _ = this.update_in(window, |page: &mut Self, window, cx| {
                page.committing = false;
                match result {
                    Ok(result) => {
                        if let Some(main) = page.main_page.upgrade() {
                            main.update(cx, |main, cx| main.refresh(cx));
                        }
                        if let Some(app) = page.app.upgrade() {
                            app.update(cx, |app, cx| app.close_panel_impl(cx));
                        }
                        window.push_notification(
                            tf(
                                "已导入 {added} 条，跳过 {skipped} 条重复连接。",
                                &[&result.added.to_string(), &result.duplicates.to_string()],
                            ),
                            cx,
                        );
                    }
                    Err(error) => super::show_operation_error(
                        window,
                        cx,
                        t("无法导入快捷方式"),
                        error.to_string(),
                        t("请检查提示后重试，当前选择仍保留。"),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ShortcutImportPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut existing = Vec::with_capacity(self.rows.len());
        let mut repeated = Vec::with_capacity(self.rows.len());
        let mut first_selected = Vec::new();
        let mut selected = 0;
        {
            let store = AppState::global(cx).store.lock();
            for row in &self.rows {
                let Ok(draft) = &row.parsed else {
                    existing.push(false);
                    repeated.push(false);
                    continue;
                };
                selected += usize::from(draft.selected);
                let candidate = draft.collect(cx);
                let already_added = store
                    .credentials
                    .iter()
                    .any(|entry| shortcuts::same_account(&candidate, entry));
                let duplicate = draft.selected
                    && first_selected
                        .iter()
                        .any(|entry| shortcuts::same_account(&candidate, entry));
                existing.push(already_added);
                repeated.push(duplicate);
                if draft.selected
                    && shortcuts::valid_client(&candidate.client)
                    && !already_added
                    && !duplicate
                {
                    first_selected.push(candidate);
                }
            }
        }
        let failures = self.rows.iter().filter(|row| row.parsed.is_err()).count();
        let editing = !self.committing
            && selected == 1
            && !existing.iter().enumerate().any(|(i, duplicate)| {
                *duplicate
                    && self.rows[i]
                        .parsed
                        .as_ref()
                        .is_ok_and(|draft| draft.selected)
            });
        let reading = self.reading;
        let body = self
            .rows
            .iter()
            .enumerate()
            .map(|(index, row)| {
                let file_name = div()
                    .text_sm()
                    .text_color(super::tokens::text_secondary(cx))
                    .truncate()
                    .child(row.file_name.clone());
                let content = match &row.parsed {
                    Ok(draft) => {
                        let valid = shortcuts::valid_client(draft.client.read(cx).value().trim());
                        let status = if !valid {
                            t("待补集团")
                        } else if existing[index] {
                            t("已添加，导入时跳过")
                        } else if repeated[index] {
                            t("本批重复，导入时跳过")
                        } else if draft.matched_logon {
                            t("可导入")
                        } else {
                            t("请核对 SAP Logon 中的连接")
                        };
                        let connection = &draft.connection;
                        h_flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Checkbox::new(("shortcut-check", index))
                                    .accessibility_label(row.file_name.clone())
                                    .checked(draft.selected)
                                    .disabled(self.committing)
                                    .on_click(cx.listener(move |page, checked: &bool, _, cx| {
                                        if let Ok(draft) = &mut page.rows[index].parsed {
                                            draft.selected = *checked;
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
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(connection.connection_id.clone()),
                                    )
                                    .child(file_name)
                                    .child(div().text_sm().truncate().child(format!(
                                        "{} · {} · {}",
                                        connection.system_id,
                                        connection.username,
                                        connection.language
                                    )))
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(if valid {
                                                super::tokens::text_secondary(cx)
                                            } else {
                                                cx.theme().danger
                                            })
                                            .child(status),
                                    ),
                            )
                            .child(
                                v_flex()
                                    .flex_none()
                                    .w(px(84.))
                                    .gap_1()
                                    .child(div().text_sm().child(t("集团")))
                                    .child(
                                        Input::new(&draft.client)
                                            .aria_label(format!(
                                                "{} · {}",
                                                t("集团"),
                                                row.file_name
                                            ))
                                            .small()
                                            .disabled(self.committing),
                                    ),
                            )
                            .into_any_element()
                    }
                    Err(reason) => v_flex()
                        .gap_1()
                        .child(file_name)
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().danger)
                                .child(localize_file_error(reason)),
                        )
                        .into_any_element(),
                };
                div()
                    .id(("shortcut-row", index))
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(content)
            })
            .collect::<Vec<_>>();
        v_flex()
            .absolute()
            .inset_0()
            .p_4()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(super::tokens::text_secondary(cx))
                    .child(t("核对连接和集团。导入后可在连接列表补填登录密码。")),
            )
            .child(if reading {
                v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .child(Spinner::new())
                    .child(tf(
                        "正在读取 {count} 个快捷方式…",
                        &[&self.selected_count.to_string()],
                    ))
                    .into_any_element()
            } else {
                div()
                    .id("shortcut-preview-rows")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .children(body)
                    .into_any_element()
            })
            .child(
                h_flex()
                    .flex_none()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .text_sm()
                            .text_color(super::tokens::text_secondary(cx))
                            .child(if self.committing {
                                t("正在导入…").to_string()
                            } else {
                                tf(
                                    "已选 {count} 条 · 读取失败 {failed} 个",
                                    &[&selected.to_string(), &failures.to_string()],
                                )
                            }),
                    )
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .child(
                                Button::new("cancel-shortcut-preview")
                                    .label(t("取消"))
                                    .disabled(self.committing)
                                    .on_click(cx.listener(|page, _, _, cx| {
                                        if let Some(app) = page.app.upgrade() {
                                            app.update(cx, |app, cx| app.close_panel_impl(cx));
                                        }
                                    })),
                            )
                            .child(
                                Button::new("edit-shortcut-draft")
                                    .outline()
                                    .label(t("打开编辑"))
                                    .disabled(!editing)
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        let mut selected = page.to_import(cx);
                                        if selected.len() == 1 {
                                            if let Some(app) = page.app.upgrade() {
                                                app.update(cx, |app, cx| {
                                                    app.open_credential_draft(
                                                        selected.pop(),
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            }
                                        }
                                    })),
                            )
                            .child(
                                Button::new("import-shortcut-confirm")
                                    .primary()
                                    .label(t("确认导入"))
                                    .disabled(self.reading || self.committing || selected == 0)
                                    .on_click(cx.listener(|page, _, window, cx| {
                                        page.confirm_import(window, cx)
                                    })),
                            ),
                    ),
            )
    }
}
