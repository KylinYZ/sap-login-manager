//! SAP Landscape 连接导入弹窗
//!
//! 对应 Tauri 版 SapImportModal.tsx：
//! - 读取本机 SAP Logon 配置（后台线程，避免阻塞 UI）
//! - 表格展示：勾选 / 连接名 / 系统 / 实例号 / 服务器 / 描述
//! - 已导入的连接禁选并弱化显示
//! - 按 Workspace 自动创建自建分组（后端处理）

use super::i18n::{t, tf};
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::table::{Column, DataTable, TableDelegate, TableState};
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sap_cmd::{landscape_row_key as row_key, LandscapeRowKey, LandscapeStatus};
use std::collections::{HashMap, HashSet};

use sap_backend::commands::sap as sap_cmd;
use sap_backend::models::SapConnection;

use crate::state::AppState;

use super::main_page::MainPage;
use super::SapApp;

/// 导入表格委托
struct ImportTableDelegate {
    /// 全量连接
    connections: Vec<SapConnection>,
    /// 过滤关键词（小写）
    filter: String,
    /// 可见连接（过滤后）
    visible: Vec<SapConnection>,
    /// 每条连接的预览状态
    existing: HashMap<LandscapeRowKey, LandscapeStatus>,
    /// 勾选的连接标识
    selected: HashSet<LandscapeRowKey>,
}

impl ImportTableDelegate {
    fn new() -> Self {
        Self {
            connections: Vec::new(),
            filter: String::new(),
            visible: Vec::new(),
            existing: HashMap::new(),
            selected: HashSet::new(),
        }
    }

    /// 设置数据（保留当前过滤词）
    fn set_data(
        &mut self,
        connections: Vec<SapConnection>,
        existing: HashMap<LandscapeRowKey, LandscapeStatus>,
    ) {
        // An unchecked eligible row is an explicit exclusion for as long as it stays eligible.
        self.selected = existing
            .iter()
            .filter(|(key, status)| {
                **status == LandscapeStatus::New
                    && (self.existing.get(*key) != Some(&LandscapeStatus::New)
                        || self.selected.contains(*key))
            })
            .map(|(key, _)| key.clone())
            .collect();
        self.existing = existing;
        self.refilter(connections);
    }

    /// 更新过滤词并重算可见行（take/存回，避免每次按键全量 clone 连接列表）
    fn set_filter(&mut self, filter: String) {
        let connections = std::mem::take(&mut self.connections);
        self.filter = filter.to_lowercase();
        self.refilter(connections);
    }

    fn refilter(&mut self, connections: Vec<SapConnection>) {
        let q = self.filter.clone();
        self.visible = connections
            .iter()
            .filter(|c| {
                if q.is_empty() {
                    return true;
                }
                let ws = c.workspace_name.clone().unwrap_or_default();
                let desc = c.description.clone().unwrap_or_default();
                c.name.to_lowercase().contains(&q)
                    || c.system_id
                        .as_deref()
                        .unwrap_or_default()
                        .to_lowercase()
                        .contains(&q)
                    || ws.to_lowercase().contains(&q)
                    || desc.to_lowercase().contains(&q)
            })
            .cloned()
            .collect();
        self.connections = connections;
    }

    /// 可选行（可见且未导入）
    fn selectable_names(&self) -> Vec<LandscapeRowKey> {
        self.visible
            .iter()
            .map(row_key)
            .filter(|key| self.existing.get(key) == Some(&LandscapeStatus::New))
            .collect()
    }

    fn single_candidate(&self) -> bool {
        self.selected.len() == 1
            && self
                .existing
                .values()
                .filter(|status| **status == LandscapeStatus::New)
                .count()
                == 1
    }

    /// 全选 / 取消全选（仅可选行）
    fn toggle_select_all(&mut self, cx: &mut Context<TableState<Self>>) {
        let selectable = self.selectable_names();
        let all_selected = selectable.iter().all(|n| self.selected.contains(n));
        if all_selected {
            for n in &selectable {
                self.selected.remove(n);
            }
        } else {
            for n in selectable {
                self.selected.insert(n);
            }
        }
        cx.notify();
    }

    /// 勾选的连接（含被过滤隐藏的）
    fn take_selected(&self) -> Vec<SapConnection> {
        self.connections
            .iter()
            .filter(|c| self.selected.contains(&row_key(c)))
            .cloned()
            .collect()
    }
}

impl TableDelegate for ImportTableDelegate {
    fn columns_count(&self, _: &App) -> usize {
        6
    }

    fn rows_count(&self, _: &App) -> usize {
        self.visible.len()
    }

    fn column(&self, ix: usize, _: &App) -> Column {
        match ix {
            0 => Column::new("check", "")
                .width(px(48.))
                .text_center()
                .selectable(false)
                .resizable(false)
                .movable(false)
                .p_0(),
            1 => Column::new("name", t("连接名"))
                .width(px(188.))
                .min_width(px(100.))
                .max_width(px(280.)),
            2 => Column::new("sysid", t("系统"))
                .width(px(64.))
                .movable(false),
            3 => Column::new("workspace", t("工作空间"))
                .width(px(122.))
                .movable(false),
            4 => Column::new("server", t("服务器"))
                .width(px(179.))
                .movable(false),
            _ => Column::new("status", t("状态"))
                .width(px(135.))
                .movable(false),
        }
    }

    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix == 0 {
            let selectable = self.selectable_names();
            let all_selected =
                !selectable.is_empty() && selectable.iter().all(|n| self.selected.contains(n));
            return h_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    Checkbox::new("import-check-all")
                        .accessibility_label(t("全选 / 取消全选"))
                        .tooltip(t("全选 / 取消全选"))
                        .large()
                        .disabled(selectable.is_empty())
                        .checked(all_selected)
                        .on_click(cx.listener(|table, _, _, cx| {
                            table.delegate_mut().toggle_select_all(cx);
                        })),
                )
                .into_any_element();
        }
        div()
            .size_full()
            .child(self.column(col_ix, cx).name.clone())
            .into_any_element()
    }

    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        // Keep the element identity stable when search changes the visible indices.
        let row = self.visible.get(row_ix);
        let Some(row) = row else {
            return div().id("missing-import-row");
        };
        let key = row_key(row);
        let checked = self.selected.contains(&key);
        let exists = self.existing.get(&key) != Some(&LandscapeStatus::New);
        let stable_row = self
            .connections
            .iter()
            .position(|connection| row_key(connection) == key)
            .unwrap_or(row_ix);
        let sel_bg = {
            let mut c = cx.theme().primary;
            c.a = 0.08;
            c
        };
        div()
            .id(("import-row", stable_row))
            .border_b_1()
            .border_color(cx.theme().border)
            .when(checked && !exists, |this| this.bg(sel_bg))
            .when(!exists, |this| {
                this.on_click(cx.listener(move |table, _, _, cx| {
                    let d = table.delegate_mut();
                    if !d.selected.remove(&key) {
                        d.selected.insert(key.clone());
                    }
                    cx.notify();
                }))
            })
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        // 恢复建议：无过滤时指路设置项；有过滤时提示清空搜索
        let (empty_hint, has_filter) = if self.filter.is_empty() {
            (
                if crate::preview_mode() {
                    t("可手动添加测试连接，或提供预览配置后重新读取。")
                } else {
                    t("请在 SAP Logon 中确认已配置连接，再重新读取，或手动添加。")
                },
                false,
            )
        } else {
            (t("试试更换或清空搜索关键词"), true)
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                Icon::new(IconName::FileText)
                    .size_8()
                    .text_color(cx.theme().muted_foreground),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(super::tokens::TS_BASE))
                    .text_color(cx.theme().muted_foreground)
                    .child(if has_filter {
                        t("未找到匹配的连接").to_string()
                    } else {
                        t(if crate::preview_mode() {
                            "预览数据中没有连接"
                        } else {
                            "未找到本机 SAP 连接"
                        })
                        .to_string()
                    }),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(super::tokens::TS_SM))
                    .text_color(cx.theme().muted_foreground)
                    .child(empty_hint.to_string()),
            )
            .into_any_element()
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let Some(conn) = self.visible.get(row_ix) else {
            return div().into_any_element();
        };
        let name = conn.name.clone();
        let key = row_key(conn);
        let status = self
            .existing
            .get(&key)
            .unwrap_or(&LandscapeStatus::Incomplete);

        match col_ix {
            // 勾选
            0 => {
                let stable_row = self
                    .connections
                    .iter()
                    .position(|connection| row_key(connection) == key)
                    .unwrap_or(row_ix);
                let checked = self.selected.contains(&key);
                let exists = status != &LandscapeStatus::New;
                h_flex()
                    .size_full()
                    .items_center()
                    .justify_center()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        Checkbox::new(("import-check", stable_row))
                            .accessibility_label(name)
                            .large()
                            .checked(checked)
                            .disabled(exists)
                            .on_click(cx.listener(move |table, checked: &bool, _, cx| {
                                let d = table.delegate_mut();
                                if *checked {
                                    d.selected.insert(key.clone());
                                } else {
                                    d.selected.remove(&key);
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            // 连接名：仅名称（已导入行文字弱化，可导入性由勾选框禁用体现）
            1 => {
                let exists = status != &LandscapeStatus::New;
                h_flex()
                    .size_full()
                    .items_center()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(super::tokens::TS_BASE))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if exists {
                                cx.theme().muted_foreground
                            } else {
                                cx.theme().foreground
                            })
                            .truncate()
                            .child(name),
                    )
                    .into_any_element()
            }
            // 系统
            2 => cell_text(conn.system_id.clone().unwrap_or_default(), cx),
            3 => cell_text(
                conn.workspace_name
                    .clone()
                    .or_else(|| conn.source_file.clone())
                    .unwrap_or_default(),
                cx,
            ),
            4 => cell_text(
                sap_cmd::landscape_target_summary(&sap_cmd::landscape_draft(conn)),
                cx,
            ),
            _ => {
                if let LandscapeStatus::Conflict { saved_target } = status {
                    let detail = tf(
                        "已保存目标为 {target}。请在连接列表核对原记录。",
                        &[saved_target],
                    );
                    return Button::new(("import-conflict", row_ix))
                        .small()
                        .label(t("查看冲突"))
                        .on_click(move |_, window, cx| {
                            super::show_operation_error(
                                window,
                                cx,
                                t("目标变化，需核对"),
                                detail.clone(),
                                t("现有连接和账号已保留。"),
                            )
                        })
                        .into_any_element();
                }
                cell_text(
                    t(match status {
                        LandscapeStatus::New => "可添加",
                        LandscapeStatus::Existing => "已添加",
                        LandscapeStatus::SourceConflict => "来源目标冲突",
                        LandscapeStatus::Incomplete => "目标信息不完整",
                        LandscapeStatus::Conflict { .. } => "目标变化，需核对",
                    })
                    .into(),
                    cx,
                )
            }
        }
    }
}

/// 普通文本单元格
fn cell_text(text: String, cx: &App) -> AnyElement {
    h_flex()
        .size_full()
        .items_center()
        .min_w_0()
        .child(
            div()
                .text_size(px(super::tokens::TS_SM))
                .text_color(cx.theme().foreground)
                .truncate()
                .child(text),
        )
        .into_any_element()
}

pub struct SapImportPage {
    weak_main: WeakEntity<MainPage>,
    /// 根视图弱引用：面板模式下关闭自身（取消/导入成功后返回主界面）
    weak_app: WeakEntity<SapApp>,
    /// 导入来源（顶部三态切换，与导出面板同款布局）
    source: super::ImportSource,
    /// 备份/BAT 导入子面板（首次切到对应来源时惰性创建）
    backup_panel: Option<Entity<super::BackupImportPanel>>,
    loading: bool,
    /// v5 Should #8：部分 Landscape 文件解析失败的原因（不阻断导入，但可见）
    warnings: Option<String>,
    gui_count: Option<usize>,
    committing: bool,
    show_legacy_sources: bool,
    /// 导入表格
    table: Entity<TableState<ImportTableDelegate>>,
    filter_input: Entity<InputState>,
    _filter_subscription: Subscription,
    _table_subscription: Subscription,
}

impl SapImportPage {
    pub fn new(
        weak_main: WeakEntity<MainPage>,
        weak_app: WeakEntity<SapApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(
            weak_main,
            weak_app,
            super::ImportSource::SapConfig,
            window,
            cx,
        )
    }

    pub(super) fn new_legacy(
        weak_main: WeakEntity<MainPage>,
        weak_app: WeakEntity<SapApp>,
        source: super::ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::create(weak_main, weak_app, source, window, cx)
    }

    pub(super) fn is_committing(&self, cx: &App) -> bool {
        self.committing
            || self
                .backup_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).is_committing())
    }

    fn create(
        weak_main: WeakEntity<MainPage>,
        weak_app: WeakEntity<SapApp>,
        source: super::ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let filter_input = cx
            .new(|cx| InputState::new(window, cx).placeholder(t("筛选连接名 / 描述 / Workspace")));
        let table = cx.new(|cx| {
            TableState::new(ImportTableDelegate::new(), window, cx)
                .row_selectable(false)
                .col_selectable(false)
                .cell_selectable(false)
                .col_movable(false)
                .sortable(false)
                .col_resizable(true)
        });
        let _filter_subscription =
            cx.subscribe_in(&filter_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let f = this.filter_input.read(cx).value().to_string();
                    this.table.update(cx, |t, cx| {
                        t.delegate_mut().set_filter(f);
                        t.refresh(cx);
                    });
                    cx.notify();
                }
            });

        let _table_subscription = cx.observe(&table, |_, _, cx| cx.notify());

        let mut page = Self {
            weak_main,
            weak_app,
            source: super::ImportSource::SapConfig,
            backup_panel: None,
            loading: false,
            warnings: None,
            gui_count: None,
            committing: false,
            show_legacy_sources: source == super::ImportSource::Backup,
            table,
            filter_input,
            _filter_subscription,
            _table_subscription,
        };
        if source == super::ImportSource::SapConfig {
            page.load_sap_connections(window, cx);
        } else {
            page.switch_source(source, window, cx);
        }
        page
    }

    /// 后台读取 SAP 配置（文件解析较慢）。
    /// v5 Consider #25：抽成可重入方法 —— 首次加载、错误页「重试」按钮、
    /// 切回「SAP 配置」数据源时都可重新读取，error 不再是终态。
    fn load_sap_connections(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.loading = true;
        self.warnings = None;
        cx.notify();

        let store = AppState::global(cx).store.clone();
        let preview = crate::preview_mode().then(|| crate::data_dir().join("SAPUILandscape.xml"));
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    let (connections, errors, gui_count) = if let Some(path) = preview {
                        let (connections, errors) =
                            sap_backend::sap_parser::scan_preview_landscape(&path);
                        (connections, errors, 0)
                    } else {
                        sap_backend::sap_parser::discover_sap_logon()
                    };
                    let saved = store.lock().credentials.clone();
                    let existing = sap_cmd::landscape_preview(&connections, &saved);
                    (connections, errors, gui_count, existing)
                })
                .await;

            _ = this.update_in(window, |page: &mut SapImportPage, window, cx| {
                page.loading = false;
                let (conns, errs, gui_count, existing) = result;
                page.gui_count = Some(gui_count);
                if !conns.is_empty() || errs.is_empty() {
                    page.table.update(cx, |t, cx| {
                        t.delegate_mut().set_data(conns, existing);
                        t.refresh(cx);
                    });
                }
                page.warnings = (!errs.is_empty()).then(|| errs.join("；"));
                // If the panel was closed while reading, its weak entity can no longer be updated.
                if let Some(message) = page.warnings.as_ref() {
                    super::show_operation_error(
                        window,
                        cx,
                        t("SAP 配置读取未完成"),
                        message.chars().take(400).collect(),
                        t("可使用已读到的连接，或检查配置后重新读取。"),
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// 切换导入来源（首次切到备份/BAT 时创建子面板）
    fn switch_source(
        &mut self,
        source: super::ImportSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_committing(cx) {
            return;
        }
        self.source = source;
        if source != super::ImportSource::SapConfig && self.backup_panel.is_none() {
            let pw_state = cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder(t("输入主密码以验证"))
            });
            let pw_for_click = pw_state.clone();
            self.backup_panel = Some(cx.new(|cx| {
                super::BackupImportPanel::new(pw_state, pw_for_click, self.weak_app.clone(), cx)
            }));
        }
        if let Some(p) = &self.backup_panel {
            p.update(cx, |p, _| p.set_source(source));
        }
        cx.notify();
    }

    /// 执行导入
    fn do_import(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading || self.committing {
            return;
        }
        let delegate = self.table.read(cx).delegate();
        let conns = delegate.take_selected();
        if let [conn] = conns.as_slice() {
            if delegate.single_candidate() {
                let draft = sap_cmd::landscape_draft(conn);
                // 切换面板会读取当前导入页的提交状态，须等本次点击更新结束。
                let weak_app = self.weak_app.clone();
                window.defer(cx, move |window, cx| {
                    if let Some(app) = weak_app.upgrade() {
                        app.update(cx, |app, cx| app.open_landscape_draft(draft, window, cx));
                    }
                });
                return;
            }
        }
        if conns.is_empty() {
            window.push_notification(t("请先勾选要导入的连接"), cx);
            return;
        }

        let store = AppState::global(cx).store.clone();
        let weak_main = self.weak_main.clone();
        let weak_app = self.weak_app.clone();
        self.committing = true;
        cx.notify();

        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move { sap_cmd::import_sap_connections(&store, conns) })
                .await;

            _ = this.update_in(window, |page: &mut SapImportPage, window, cx| {
                page.committing = false;
                match result {
                    Ok(result) => {
                        if let Some(main) = weak_main.upgrade() {
                            main.update(cx, |p, cx| p.refresh(cx));
                        }
                        if let Some(app) = weak_app.upgrade() {
                            app.update(cx, |app, cx| app.close_panel_impl(cx));
                        }
                        window.push_notification(tf("已添加 {added} 个连接，跳过 {skipped} 个。缺少登录信息的连接可点补全。",
                            &[&result.added.to_string(), &result.skipped.to_string()]), cx);
                    }
                    Err(e) => super::show_operation_error(window, cx, t("导入失败"), e.to_string(), t("请检查提示后重试，当前选择仍保留。")),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for SapImportPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected_count = self.table.read(cx).delegate().selected.len();

        let body = if self.loading || self.committing {
            v_flex()
                .id("import-loading")
                .flex_1()
                .min_h_0()
                .items_center()
                .justify_center()
                .gap_3()
                .child(Spinner::new().color(cx.theme().primary))
                .child(
                    div()
                        .text_size(px(super::tokens::TS_BASE))
                        .text_color(cx.theme().muted_foreground)
                        .child(t(if self.committing {
                            "正在保存所选连接…"
                        } else {
                            "正在读取本机 SAP 配置…"
                        })),
                )
                .into_any_element()
        } else {
            let result_count = self.table.read(cx).delegate().visible.len();
            let table_height = 37. + 36. * result_count.clamp(3, 10) as f32;
            v_flex()
                .flex_1()
                .min_h_0()
                .gap_3()
                .when_some(self.warnings.clone(), |this, warning| {
                    this.child(
                        div()
                            .id("import-partial-warning")
                            .text_size(px(super::tokens::TS_SM))
                            .text_color(cx.theme().danger)
                            .child(tf(
                                "部分配置读取失败，列表可能不完整：{e}",
                                &[&warning.chars().take(160).collect::<String>()],
                            )),
                    )
                })
                .child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&self.filter_input)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(super::tokens::TS_SM))
                                .text_color(cx.theme().muted_foreground)
                                .child(tf("{total} 个连接", &[&result_count.to_string()])),
                        )
                        .child(
                            Button::new("import-refresh")
                                .outline()
                                .label(t("重新读取"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.load_sap_connections(window, cx)
                                })),
                        ),
                )
                .child(
                    div()
                        .id("import-table-box")
                        .flex_1()
                        .min_h_0()
                        .max_h(px(table_height))
                        .when(result_count > 0, |table_box| {
                            table_box
                                .rounded_lg()
                                .border_1()
                                .border_color(cx.theme().border)
                        })
                        .overflow_hidden()
                        .child(
                            DataTable::new(&self.table)
                                .bordered(false)
                                .header_row_height(px(36.))
                                .with_size(px(36.)),
                        ),
                )
                .into_any_element()
        };

        let is_sap = self.source == super::ImportSource::SapConfig;
        let is_backup = self.source == super::ImportSource::Backup;

        v_flex()
            .absolute()
            .inset_0()
            .px_5()
            .py_4()
            .gap_3()
            .when(self.show_legacy_sources, |this| {
                this.child(
                    h_flex()
                        .bg(cx.theme().secondary)
                        .rounded_md()
                        .p(px(2.))
                        .gap(px(2.))
                        .child(
                            super::segmented_item(
                                "import-src-backup",
                                t("备份 JSON 文件"),
                                is_backup,
                                cx,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| {
                                    this.switch_source(super::ImportSource::Backup, window, cx)
                                },
                            )),
                        )
                        .child(
                            super::segmented_item("import-src-bat", t("BAT 脚本"), !is_backup, cx)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.switch_source(super::ImportSource::Bat, window, cx)
                                })),
                        ),
                )
            })
            // SAP 配置来源的说明
            .when(is_sap, |this| {
                this.child(
                    div()
                        .text_size(px(super::tokens::TS_BASE))
                        .text_color(cx.theme().muted_foreground)
                        .child(match self.gui_count {
                            _ if crate::preview_mode() => t(
                                "预览模式仅使用隔离的示例配置。请正常启动以读取本机 SAP Logon。",
                            )
                            .to_string(),
                            Some(0) => t("未检测到 SAP GUI。登录前请安装，或在高级设置中指定。")
                                .to_string(),
                            Some(count) => tf(
                                "已检测到 {n} 个 SAP GUI 安装。缺少集团和账号时可稍后补全。",
                                &[&count.to_string()],
                            ),
                            None => t("正在检测本机 SAP GUI 和 SAP Logon 连接…").into(),
                        }),
                )
            })
            // 主体：SAP 配置表格 / 备份与 BAT 子面板（子面板自带确认按钮）
            .child(if !is_sap {
                self.backup_panel
                    .clone()
                    .map(|p| p.into_any_element())
                    .unwrap_or_else(|| div().into_any_element())
            } else {
                body
            })
            // 底部操作（仅 SAP 配置来源需要；备份/BAT 由子面板自带确认按钮）
            .when(is_sap, |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .pt_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(super::tokens::TS_SM))
                                .text_color(cx.theme().muted_foreground)
                                .child(tf("已选 {count}", &[&selected_count.to_string()])),
                        )
                        .child(
                            Button::new("import-manual")
                                .disabled(self.committing)
                                .label(t("手动添加"))
                                .on_click(|_, window, cx| {
                                    super::open_credential_panel(None, window, cx)
                                }),
                        )
                        .child(
                            Button::new("import-cancel")
                                .disabled(self.committing)
                                .label(t("取消"))
                                .on_click({
                                    let weak_app = self.weak_app.clone();
                                    move |_, _, cx| {
                                        if let Some(app) = weak_app.upgrade() {
                                            app.update(cx, |app, cx| app.close_panel_impl(cx));
                                        }
                                    }
                                }),
                        )
                        .child(
                            Button::new("import-confirm")
                                .primary()
                                .disabled(selected_count == 0 || self.loading || self.committing)
                                .label(if self.table.read(cx).delegate().single_candidate() {
                                    t("确认登录信息").into()
                                } else {
                                    tf("导入 {selected_count} 项", &[&selected_count.to_string()])
                                })
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.do_import(window, cx);
                                })),
                        ),
                )
            })
    }
}

#[cfg(test)]
mod selection_tests {
    use super::{
        row_key, AppState, ImportTableDelegate, LandscapeStatus, SapApp, SapConnection,
        SapImportPage,
    };
    use gpui_kit::{component::Root, AppContext as _, TestAppContext, TestDispatcher};
    use std::collections::HashMap;

    fn connection(id: &str) -> SapConnection {
        serde_json::from_value(serde_json::json!({"name": id, "uuid": id})).unwrap()
    }

    #[test]
    fn legacy_import_commit_prevents_exit_and_source_switch() {
        use super::super::{window_finish_state_for, ImportSource, WindowFinish};

        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        let mut app_handle = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(super::super::MasterSecret::new("offline test".into()), window, cx);
            });
            app_handle = Some(app.clone());
            Root::new(app, window, cx)
        });
        let app = app_handle.expect("app created");
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                app.open_legacy_import(ImportSource::Bat, window, cx);
            });
            let page = app
                .read(cx)
                .active_panel
                .clone()
                .unwrap()
                .downcast::<SapImportPage>()
                .unwrap();
            assert!(page.read(cx).source == ImportSource::Bat);
            let backup = page.read(cx).backup_panel.clone().expect("legacy import exists");
            for source in [ImportSource::Backup, ImportSource::Bat] {
                page.update(cx, |page, cx| page.switch_source(source, window, cx));
                backup.update(cx, |panel, _| panel.set_committing_for_test(true));
                assert!(matches!(window_finish_state_for(cx, true), WindowFinish::Busy));
                page.update(cx, |page, cx| {
                    page.switch_source(ImportSource::SapConfig, window, cx);
                    assert!(page.source == source);
                });
                backup.update(cx, |panel, _| panel.set_committing_for_test(false));
                assert!(matches!(window_finish_state_for(cx, true), WindowFinish::Ready));
            }
        });
    }

    #[test]
    fn single_landscape_confirmation_opens_editor_after_page_update() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        let mut app_handle = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(
                    super::super::MasterSecret::new("offline test".into()),
                    window,
                    cx,
                );
            });
            app_handle = Some(app.clone());
            Root::new(app, window, cx)
        });
        let app = app_handle.expect("app created");

        cx.update(|window, cx| {
            let main = app.read(cx).main_page.as_ref().unwrap().downgrade();
            // Seed the table without scanning the machine's SAP Logon files.
            let page = cx.new(|cx| {
                SapImportPage::new_legacy(
                    main,
                    app.downgrade(),
                    super::super::ImportSource::Backup,
                    window,
                    cx,
                )
            });
            let conn: SapConnection = serde_json::from_value(serde_json::json!({
                "name": "Offline example", "uuid": "test-service", "server": "sap.example.invalid",
                "connection_type": "direct", "system_id": "DEV", "system_number": "00", "client": "030",
            })).unwrap();
            app.update(cx, |app, cx| app.set_panel("Offline import", "import", page.clone().into(), cx));
            page.update(cx, |page, cx| {
                page.switch_source(super::super::ImportSource::SapConfig, window, cx);
                page.table.update(cx, |table, _| {
                    let statuses = HashMap::from([(row_key(&conn), LandscapeStatus::New)]);
                    table.delegate_mut().set_data(vec![conn], statuses);
                });
                page.do_import(window, cx);
                assert!(app.read(cx).active_form().is_none());
            });
        });
        cx.update(|window, cx| {
            assert!(app.read(cx).active_form().is_some());
            assert!(!AppState::global(cx)
                .store
                .lock()
                .credentials
                .iter()
                .any(|item| item.uuid == "test-service"));
            window.draw(cx).clear(cx);
        });
    }

    #[test]
    fn initial_read_checks_all_eligible_rows() {
        let mut table = ImportTableDelegate::new();
        let new_a = connection("A");
        let new_b = connection("B");
        let existing = connection("C");
        let conflict = connection("D");
        let statuses = HashMap::from([
            (row_key(&new_a), LandscapeStatus::New),
            (row_key(&new_b), LandscapeStatus::New),
            (row_key(&existing), LandscapeStatus::Existing),
            (row_key(&conflict), LandscapeStatus::SourceConflict),
        ]);
        table.set_data(vec![new_a, new_b, existing, conflict], statuses);
        assert!(!table.single_candidate());
        let selected: Vec<_> = table
            .take_selected()
            .into_iter()
            .map(|conn| conn.name)
            .collect();
        assert_eq!(selected, ["A", "B"]);
    }

    #[test]
    fn reread_keeps_exclusions_and_selects_newly_eligible_rows() {
        let mut table = ImportTableDelegate::new();
        let excluded = connection("A");
        let removed = connection("B");
        let now_eligible = connection("C");
        let new = connection("D");
        table.set_data(
            vec![excluded.clone(), removed.clone(), now_eligible.clone()],
            HashMap::from([
                (row_key(&excluded), LandscapeStatus::New),
                (row_key(&removed), LandscapeStatus::New),
                (row_key(&now_eligible), LandscapeStatus::Incomplete),
            ]),
        );
        table.selected.remove(&row_key(&excluded));
        table.set_filter("D".into());
        table.set_data(
            vec![new.clone(), now_eligible.clone(), excluded.clone()],
            HashMap::from([
                (row_key(&new), LandscapeStatus::New),
                (row_key(&now_eligible), LandscapeStatus::New),
                (row_key(&excluded), LandscapeStatus::New),
            ]),
        );
        assert_eq!(table.visible.len(), 1);
        let selected: Vec<_> = table
            .take_selected()
            .into_iter()
            .map(|conn| conn.name)
            .collect();
        assert_eq!(selected, ["D", "C"]);
    }
}
