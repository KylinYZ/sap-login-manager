//! 主界面：搜索 + 分组筛选 + 凭据卡片列表（多选 / 置顶 / 批量操作）
//!
//! 对应 Tauri 版 App.tsx 主列表：
//! - 搜索匹配：显示名/连接名/系统/客户端/用户名/描述/服务器/路由/登录组/SNC 名/环境/分组名
//! - 分组筛选：全部（默认分组=全部）→ 收藏 → 系统分组（按环境）→ 自定义分组（按 group_id）
//! - 卡片式列表（uniform_list 虚拟滚动），后台线程执行 SAP 登录
//! - 多选：勾选框 / Ctrl、Shift 点选；底部批量操作栏

use super::MasterSecret;
use super::i18n::{t, tf};
use std::collections::{HashMap, HashSet};

use gpui_kit::assets::IconName;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::popover::Popover;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme as _, Colorize as _, Disableable as _, Icon, Sizable as _, ThemeStyled as _,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sap_backend::commands::{credentials as cred_cmd, sap as sap_cmd, settings as settings_cmd};
use sap_backend::models::{Credential, Group, ViewMode};

use crate::state::AppState;

use super::credential_card;
use super::credential_form::{ENV_CODES, LANG_CODES, environment_label, language_label};
use super::tokens;

pub(super) const SIDEBAR_WIDTH: f32 = 184.;
pub(super) const SIDEBAR_AT: f32 = 800.;

fn environment_choices() -> [(&'static str, &'static str); 5] {
    [
        ("production", t("生产")),
        ("test", t("测试")),
        ("development", t("开发")),
        ("configuration", t("配置")),
        ("", t("未分类")),
    ]
}

use super::cred_filter::{
    SortBy, credential_in_group, env_alias, env_rank, retain_active_connections, within_recent_days,
};
pub(crate) use super::cred_filter::{group_display_name, system_group_env};

/// 分组下拉弹层：菜单行（勾选标记 + 名称 + 数量徽标）。主题色由调用方传入。
#[allow(clippy::too_many_arguments)] // 纯渲染组装函数，状态位逐项显式传参比聚合体可读
fn group_menu_row(
    id: String,
    label: String,
    count: usize,
    checked: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    hover_bg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
    primary: gpui_kit::Hsla,
) -> AnyElement {
    h_flex()
        .id(id)
        .items_center()
        .gap_2()
        .px_2()
        .py(px(6.))
        .rounded(px(super::tokens::R_INNER))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        // 按压反馈：比 hover 再深一档（secondary 中间调在明暗主题下压暗都可辨）
        .active(move |s| s.bg(hover_bg.darken(0.08)))
        .on_click(on_click)
        .child(
            div()
                .w(px(14.))
                .flex_none()
                .children(checked.then(|| Icon::new(IconName::Check).size_3().text_color(primary))),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(super::tokens::TS_SM))
                .child(label),
        )
        .child(
            div()
                .flex_none()
                .text_size(px(super::tokens::TS_XS))
                .text_color(muted)
                .child(count.to_string()),
        )
        .into_any_element()
}

/// 分组下拉弹层：分区头（chevron + 标题 + 计数，点击折叠/展开）。主题色由调用方传入。
fn group_menu_section(
    id: &'static str,
    title: String,
    collapsed: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    hover_bg: gpui_kit::Hsla,
    muted: gpui_kit::Hsla,
) -> AnyElement {
    h_flex()
        .id(id)
        .items_center()
        .gap_1()
        .mt_1()
        .px_2()
        .py_1()
        .rounded(px(super::tokens::R_INNER))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .active(move |s| s.bg(hover_bg.darken(0.08)))
        .on_click(on_click)
        .child(
            Icon::new(if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronDown
            })
            .size_3()
            .flex_none()
            .text_color(muted),
        )
        .child(
            div()
                .text_size(px(super::tokens::TS_XS))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(muted)
                .child(title),
        )
        .into_any_element()
}

pub struct MainPage {
    pub(crate) focus_handle: FocusHandle,
    /// 主密码（解锁后由 SapApp 传入；受保护副本，析构自动清零）
    master_password: MasterSecret,
    /// 搜索输入
    search_input: Entity<InputState>,
    search_query: String,
    /// 当前分组筛选：None=全部，Some("favorites")=收藏，Some("recent")=最近登录，
    /// Some(group_id)=指定分组（活动栏虚拟分组按钮读此字段做激活态）
    pub(crate) selected_group: Option<String>,
    /// 「最近使用」筛选窗口（天），设置页可改（默认 7）
    recent_days: u32,
    /// 环境快速筛选 chip（v1.2.0）：None=全部，Some("production")=指定环境；
    /// 与搜索 env: 语法、分组筛选结果层 AND 叠加，互不改写
    env_filter: Option<String>,
    /// 日常可见凭据（存储返回顺序：收藏 → 登录次数 → 最后登录）
    credentials: Vec<Credential>,
    has_archived_connections: bool,
    /// 分组
    groups: Vec<Group>,
    /// 默认分组 ID（选中时显示全部，与 Tauri 版一致）
    default_group_id: Option<String>,
    /// 筛选结果是可见凭据的下标，每次重载后重算。
    filtered: Vec<usize>,
    /// 置顶的凭据 ID
    pinned: HashSet<String>,
    hidden_in_simple: HashSet<String>,
    simple_visible: Vec<usize>,
    view_mode: ViewMode,
    compact_mode: bool,
    saving_list_change: bool,
    /// 当前排序方式
    sort_by: SortBy,
    /// 多选中的凭据 ID
    selected: HashSet<String>,
    /// Shift 起点是连接 ID，方向键当前位置单独记录。
    selection_anchor: Option<String>,
    keyboard_selected_ix: Option<usize>,
    /// 登录进行中（防重复触发）
    logging_in: bool,
    last_login_request: Option<std::time::Instant>,
    simple_selection: Option<String>,
    simple_scroll: UniformListScrollHandle,
    /// 正在登录的凭据 ID（单条登录时卡片按钮显示「登录中…」并禁用）
    logging_in_id: Option<String>,
    #[cfg(test)]
    pub(super) simulated_launch: Option<sap_backend::commands::CmdResult<()>>,
    /// 刚复制密码成功的凭据 ID（卡片显示 ✓，1.5s 后清除）
    copied_id: Option<String>,
    /// 分组下拉弹层：系统分组分区折叠状态
    collapsed_system: bool,
    /// 分组下拉弹层：自定义分组分区折叠状态
    collapsed_custom: bool,
    /// 分组下拉触发器实测宽度（on_prepaint 每帧记录，弹层与触发器同宽）
    group_pop_width: f32,
    /// 卡片列表滚动 handle（uniform_list 每帧复用，供滚动条 overlay 读取位置）
    list_scroll: UniformListScrollHandle,
    /// 分组下拉弹层滚动 handle
    group_menu_scroll: ScrollHandle,
    /// 批量移动弹层滚动 handle
    batch_move_scroll: ScrollHandle,
    /// 待确认的删除凭据 ID（Some = 弹出确认框中）
    pub(crate) pending_delete_cred_id: Option<String>,
    /// v5 Should #16：加载/刷新失败原因。非空时在列表上方显示常驻错误条，
    /// 且刷新失败不覆盖已有数据，避免「操作一下列表突然变空」被误判为丢数据。
    load_error: Option<String>,
    _search_subscription: Subscription,
}

/// 销毁时把主密码内存清零（锁定重建/退出时防明文残留堆内存）
impl Drop for MainPage {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.master_password.zeroize();
    }
}

impl MainPage {
    pub fn new(master_password: MasterSecret, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = AppState::global(cx).store.clone();
        // v5 Should #16：加载失败必须让用户看见，不能只写 no-op log 后显示空列表
        let mut load_error: Vec<String> = Vec::new();
        let mut credentials = match cred_cmd::get_credentials(&store) {
            Ok(c) => c,
            Err(e) => {
                log::warn!("加载凭据失败：{e}");
                load_error.push(tf("凭据：{e}", &[&e.to_string()]));
                Vec::new()
            }
        };
        let mut groups = match cred_cmd::get_groups(&store) {
            Ok(g) => g,
            Err(e) => {
                log::warn!("加载分组失败：{e}");
                load_error.push(tf("分组：{e}", &[&e.to_string()]));
                Vec::new()
            }
        };
        let has_archived_connections = retain_active_connections(&mut credentials, &groups);
        groups.retain(|group| !group.is_archived());
        let load_error = (!load_error.is_empty()).then(|| load_error.join("；"));
        if let Some(ref err) = load_error {
            window.push_notification(tf("加载失败：{e}", &[err]), cx);
        }
        let (default_group_setting, default_group_id, settings) = {
            let s = store.lock();
            (
                s.settings.default_group.clone(),
                sap_backend::storage::get_default_group_id(&s),
                s.settings.clone(),
            )
        };

        // 初始分组：设置中的默认分组（校验存在）
        let selected_group = match default_group_setting.as_str() {
            "" => None,
            "favorites" => Some("favorites".to_string()),
            "recent" => Some("recent".to_string()),
            gid => {
                if groups.iter().any(|g| g.id == gid) {
                    Some(gid.to_string())
                } else {
                    None
                }
            }
        };

        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t("搜索系统、集团或账号")));
        let _search_subscription =
            cx.subscribe_in(&search_input, window, |this, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = this.search_input.read(cx).value().to_string();
                    this.refilter();
                    cx.notify();
                }
            });

        let mut page = Self {
            focus_handle: cx.focus_handle(),
            master_password,
            search_input,
            search_query: String::new(),
            selected_group,
            recent_days: if settings.recent_days == 0 { 7 } else { settings.recent_days },
            env_filter: None,
            credentials,
            has_archived_connections,
            groups,
            default_group_id,
            filtered: Vec::new(),
            pinned: settings.pinned_credential_ids.into_iter().collect(),
            hidden_in_simple: settings.hidden_in_simple.into_iter().collect(),
            simple_visible: Vec::new(),
            view_mode: settings.view_mode,
            compact_mode: settings.compact_mode,
            saving_list_change: false,
            sort_by: SortBy::Default,
            selected: HashSet::new(),
            selection_anchor: None,
            keyboard_selected_ix: None,
            logging_in: false,
            last_login_request: None,
            simple_selection: None,
            simple_scroll: UniformListScrollHandle::new(),
            logging_in_id: None,
            #[cfg(test)]
            simulated_launch: None,
            copied_id: None,
            collapsed_system: false,
            collapsed_custom: false,
            group_pop_width: 280.0,
            list_scroll: UniformListScrollHandle::new(),
            group_menu_scroll: ScrollHandle::new(),
            batch_move_scroll: ScrollHandle::new(),
            pending_delete_cred_id: None,
            load_error,
            _search_subscription,
        };
        page.update_simple_visible();
        page.refilter();
        page
    }

    /// 标题栏共享搜索框：把 InputState 实体句柄交给 SapApp，
    /// 由自绘标题栏渲染同一实体（搜索状态/订阅/快捷键全部不变）
    pub(crate) fn search_input_handle(&self) -> Entity<InputState> {
        self.search_input.clone()
    }

    /// 重新加载存储数据（凭证/分组）并重算筛选。
    ///
    /// v5 Should #16：任一加载失败都**保留已有列表**并在顶部显示错误条，
    /// 不再把刚操作过的列表清空成「暂无凭据」；全部成功才清除错误条。
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // 后台写盘期间保留当前快照。该任务结束后统一从存储刷新。
        if self.saving_list_change {
            return;
        }
        let store = AppState::global(cx).store.clone();
        let mut errors: Vec<String> = Vec::new();
        let credentials = match cred_cmd::get_credentials(&store) {
            Ok(c) => Some(c),
            Err(e) => {
                log::warn!("刷新凭据失败，保留上次数据：{e}");
                errors.push(tf("凭据：{e}", &[&e.to_string()]));
                None
            }
        };
        match cred_cmd::get_groups(&store) {
            Ok(mut groups) => {
                if let Some(mut credentials) = credentials {
                    self.has_archived_connections =
                        retain_active_connections(&mut credentials, &groups);
                    self.credentials = credentials;
                }
                if self.selected_group.as_deref().is_some_and(|id| {
                    groups.iter().any(|group| group.id == id && group.is_archived())
                }) {
                    self.selected_group = None;
                    self.env_filter = None;
                }
                groups.retain(|group| !group.is_archived());
                self.groups = groups;
            }
            Err(e) => {
                log::warn!("刷新分组失败，保留上次数据：{e}");
                errors.push(tf("分组：{e}", &[&e.to_string()]));
            }
        }
        self.load_error = if errors.is_empty() {
            None
        } else {
            Some(errors.join("；"))
        };
        {
            let s = store.lock();
            self.default_group_id = sap_backend::storage::get_default_group_id(&s);
            self.pinned = s.settings.pinned_credential_ids.iter().cloned().collect();
            self.hidden_in_simple = s.settings.hidden_in_simple.iter().cloned().collect();
            self.view_mode = s.settings.view_mode;
            self.compact_mode = s.settings.compact_mode;
        }
        self.update_simple_visible();
        // 分组被删除时回退到全部（favorites/recent 为虚拟分组，不校验）
        if let Some(ref gid) = self.selected_group {
            if gid != "favorites" && gid != "recent" && !self.groups.iter().any(|g| &g.id == gid) {
                self.selected_group = None;
            }
        }
        self.refilter();
        cx.notify();
    }

    /// 分组管理穿透（v1.5.3）：从分组管理面板跳转到指定分组的凭据列表。
    /// 系统分组（环境映射）/自定义分组/收藏统一走 selected_group 语义
    /// （与 refilter 分组匹配一致）；同时清除环境 chip，避免交集为空的困惑。
    pub fn drill_to_group(&mut self, group_id: String, cx: &mut Context<Self>) {
        self.selected_group = Some(group_id);
        self.env_filter = None;
        self.refilter();
        cx.notify();
    }

    /// 活动栏虚拟分组开关：选中同组再点一次回「全部」
    ///（收藏 / 最近登录，点击后分组下拉同步切换到对应虚拟分组）
    pub(crate) fn toggle_virtual_group(&mut self, gid: &'static str, cx: &mut Context<Self>) {
        self.selected_group = if self.selected_group.as_deref() == Some(gid) {
            None
        } else {
            Some(gid.to_string())
        };
        self.env_filter = None;
        self.refilter();
        cx.notify();
    }

    /// 回到默认分组（设置 default_group；""=全部）：点击左上角 S logo 触发。
    /// 收藏 / 最近登录等临时视图由此一键还原（v1.5.6 用户反馈恢复历史行为）
    pub fn reset_to_default_group(&mut self, cx: &mut Context<Self>) {
        let dg = {
            let s = AppState::global(cx).store.lock();
            s.settings.default_group.clone()
        };
        self.selected_group = match dg.as_str() {
            "" => None,
            "favorites" => Some("favorites".to_string()),
            "recent" => Some("recent".to_string()),
            gid if self.groups.iter().any(|g| g.id == gid) => Some(gid.to_string()),
            _ => None,
        };
        self.env_filter = None;
        self.refilter();
        cx.notify();
    }

    /// 全局即打即搜写入（v1.5.7 方案 A，仅凭据列表态）：SapApp 在劫持按键后
    /// 手动调用（InputState::set_value 不发 Change 事件）——更新搜索词并清
    /// 分组/环境筛选，与「搜索默认到所有凭据列表」语义一致
    pub fn apply_search(&mut self, q: &str, cx: &mut Context<Self>) {
        self.search_query = q.to_string();
        self.selected_group = None;
        self.env_filter = None;
        self.refilter();
        cx.notify();
    }

    /// 切换界面语言后调用（设置页触发）：重烘焙构造期一次性写入 InputState
    /// 的静态文案。placeholder 不随 window.refresh() 重渲染更新，必须在
    /// 切换点显式重写（v1.5.5：修复英文模式下搜索框占位符残留中文）。
    pub fn on_language_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.search_input.clone();
        input.update(cx, |s, cx| {
            s.set_placeholder(t("搜索系统、集团或账号"), window, cx);
        });
        if !self.search_query.is_empty() {
            self.refilter();
        }
        cx.notify();
    }

    /// 重算筛选结果（搜索 + 环境 chip + 分组）
    fn refilter(&mut self) {
        // 新的搜索、分组或排序结果重新建立 Shift 起点和方向键位置。
        self.selection_anchor = None;
        self.keyboard_selected_ix = None;
        let q = self.search_query.to_lowercase();
        let selected_group = self.selected_group.as_deref();
        let env_filter = self.env_filter.as_deref();
        let default_group_id = self.default_group_id.as_deref();
        let recent_days = self.recent_days;

        // 结构化条件可以叠加（AND），其余词合并后仍在单个字段中做整串匹配。
        let mut env_filters = Vec::new();
        let mut grp_filters = Vec::new();
        let mut plain_terms = Vec::new();
        for tok in q.split_whitespace() {
            if let Some(v) = tok.strip_prefix("env:") {
                if !v.is_empty() {
                    env_filters.push(env_alias(v));
                }
            } else if let Some(v) = tok.strip_prefix("grp:") {
                if !v.is_empty() {
                    grp_filters.push(v);
                }
            } else {
                plain_terms.push(tok);
            }
        }
        let plain_q = plain_terms.join(" ");
        let structured = !env_filters.is_empty() || !grp_filters.is_empty();
        // 每个分组只计算一次存储名和当前界面译名。
        let mut group_names = HashMap::new();
        if !q.is_empty() && (!structured || !plain_q.is_empty() || !grp_filters.is_empty()) {
            for group in &self.groups {
                group_names.entry(group.id.as_str()).or_insert_with(|| {
                    (group.group_name.to_lowercase(), group_display_name(group).to_lowercase())
                });
            }
        }

        let credentials = &self.credentials;
        self.filtered.clear();
        self.filtered.extend(credentials.iter().enumerate().filter_map(|(ix, c)| {
            if env_filter.is_some_and(|e| c.environment != e)
                || !credential_in_group(c, selected_group, default_group_id, recent_days)
                || !env_filters.iter().all(|e| c.environment == *e)
            {
                return None;
            }
            if q.is_empty() {
                return Some(ix);
            }
            let group_names = c.group_id.as_deref().and_then(|id| group_names.get(id));
            let matches_group = |term: &str| {
                group_names.is_some_and(|(name, translated)| {
                    (!name.is_empty() && name.contains(term))
                        || (!translated.is_empty() && translated.contains(term))
                })
            };
            if !grp_filters.iter().all(|g| matches_group(g)) {
                return None;
            }
            if (structured && plain_q.is_empty()) || matches_group(&plain_q) {
                return Some(ix);
            }
            let fields = [
                c.display_name.as_deref().unwrap_or_default(),
                &c.connection_id,
                &c.system_id,
                &c.username,
                &c.app_server,
                &c.message_server,
                &c.system_number,
                &c.client,
                &c.description,
                &c.saprouter,
                &c.logon_group,
                &c.snc_name,
                &c.environment,
            ];
            fields
                .iter()
                .any(|field| {
                    !field.is_empty()
                        && if field.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
                            field.contains(&plain_q)
                        } else {
                            field.to_lowercase().contains(&plain_q)
                        }
                })
                .then_some(ix)
        }));

        let name_key = |ix: usize| {
            let c = &credentials[ix];
            c.display_name
                .as_deref()
                .filter(|s| !s.is_empty())
                .unwrap_or(&c.connection_id)
                .to_lowercase()
        };
        let recent = selected_group == Some("recent");
        let pinned = &self.pinned;
        let unpinned = |ix: usize| !recent && !pinned.contains(&credentials[ix].id);
        match self.sort_by {
            SortBy::Default => {
                let all_ungrouped = self.filtered.iter().all(|&ix| {
                    credentials[ix].group_id.as_deref().is_none_or(str::is_empty)
                });
                if all_ungrouped {
                    self.filtered.sort_by_cached_key(|&ix| name_key(ix));
                } else if self.filtered.iter().any(|&ix| credentials[ix].login_count > 0) {
                    self.filtered.sort_by_key(|&ix| {
                        let c = &credentials[ix];
                        (std::cmp::Reverse(c.login_count), env_rank(&c.environment), std::cmp::Reverse(c.last_login_at))
                    });
                } else {
                    self.filtered.sort_by_key(|&ix| env_rank(&credentials[ix].environment));
                }
            }
            SortBy::Frequently => self.filtered.sort_by_cached_key(|&ix| {
                (unpinned(ix), std::cmp::Reverse(credentials[ix].login_count))
            }),
            SortBy::Recent => self.filtered.sort_by_cached_key(|&ix| {
                (unpinned(ix), std::cmp::Reverse(credentials[ix].last_login_at))
            }),
            SortBy::Name => self.filtered.sort_by_cached_key(|&ix| (unpinned(ix), name_key(ix))),
        }
        // 最近登录按时间优先，同时间仍按所选排序方式排列。
        if recent && self.sort_by != SortBy::Recent {
            self.filtered.sort_by_key(|&ix| std::cmp::Reverse(credentials[ix].last_login_at));
        }

        if !self.selected.is_empty() {
            let ids: HashSet<&str> = self.filtered.iter().map(|&ix| credentials[ix].id.as_str()).collect();
            self.selected.retain(|id| ids.contains(id.as_str()));
        }
    }

    fn filtered_credential(&self, index: usize) -> Option<&Credential> {
        self.credentials.get(*self.filtered.get(index)?)
    }

    /// 当前选中的凭据 ID 列表（按 filtered 展示顺序输出——HashSet 迭代序
    /// 不确定，批量登录/删除等操作的执行顺序需要与用户所见一致）
    fn selected_ids(&self) -> Vec<String> {
        self.filtered
            .iter()
            .map(|&ix| &self.credentials[ix])
            .filter(|c| self.selected.contains(&c.id))
            .map(|c| c.id.clone())
            .collect()
    }

    /// 是否有登录任务进行中（凭据表单据此禁用登录按钮）
    pub(crate) fn is_logging_in(&self) -> bool {
        self.logging_in
    }

    /// 清空多选
    fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.selected.clear();
        self.selection_anchor = None;
        self.keyboard_selected_ix = None;
        cx.notify();
    }

    /// 全选 / 取消全选（当前展示的全部凭据）
    fn toggle_select_all(&mut self, cx: &mut Context<Self>) {
        if !self.filtered.is_empty() && self.selected.len() == self.filtered.len() {
            self.clear_selection(cx);
            return;
        } else {
            self.selected = self
                .filtered
                .iter()
                .map(|&ix| self.credentials[ix].id.clone())
                .collect();
        }
        cx.notify();
    }

    /// 单击卡片时仅选当前项，同时建立下一次 Shift 的起点。
    pub(crate) fn select_single(&mut self, cred_id: &str, ix: usize, cx: &mut Context<Self>) {
        if self.filtered_credential(ix).is_none_or(|c| c.id != cred_id) {
            return;
        }
        self.selected.clear();
        self.selected.insert(cred_id.to_owned());
        self.selection_anchor = Some(cred_id.to_owned());
        self.keyboard_selected_ix = Some(ix);
        cx.notify();
    }

    /// Ctrl 点选只切换当前项，复选框按控件回传的状态更新当前项。
    pub(crate) fn select_item(
        &mut self,
        cred_id: &str,
        ix: usize,
        checked: Option<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.filtered_credential(ix).is_none_or(|c| c.id != cred_id) {
            return;
        }
        let checked = checked.unwrap_or_else(|| !self.selected.contains(cred_id));
        if checked {
            self.selected.insert(cred_id.to_owned());
        } else {
            self.selected.remove(cred_id);
        }
        if self.selected.is_empty() {
            self.clear_selection(cx);
            return;
        }
        if checked {
            self.selection_anchor = Some(cred_id.to_owned());
            self.keyboard_selected_ix = Some(ix);
        }
        cx.notify();
    }

    /// Shift 只加入当前列表中起点和终点之间的项，保留已有选区。
    pub(crate) fn select_range(&mut self, cred_id: &str, ix: usize, cx: &mut Context<Self>) {
        if self.filtered_credential(ix).is_none_or(|c| c.id != cred_id) {
            return;
        }
        let start = self.selection_anchor.as_ref().and_then(|anchor| {
            self.filtered.iter().position(|&i| &self.credentials[i].id == anchor)
        });
        let Some(start) = start else {
            self.select_single(cred_id, ix, cx);
            return;
        };
        for &index in &self.filtered[start.min(ix)..=start.max(ix)] {
            self.selected.insert(self.credentials[index].id.clone());
        }
        self.keyboard_selected_ix = Some(ix);
        cx.notify();
    }

    // === 业务操作（供卡片 / 批量操作栏调用） ===

    /// 登录 SAP（后台线程执行 sapshcut）
    ///
    /// 统一登录可用性守卫：双击卡片 / Enter / 快速登录等入口共用本函数，
    /// 信息缺失的凭据在此兜底拦截（右键菜单与悬停按钮此前各自 disabled，
    /// 双击等路径曾绕过校验直接发起登录）
    pub fn login(&mut self, cred_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.login_with_completion(cred_id, window, cx, |success, window, cx| {
            if success {
                window.push_notification(t("已发起 SAP 登录"), cx);
            }
        });
    }

    pub(super) fn login_with_completion(
        &mut self,
        cred_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        completed: impl FnOnce(bool, &mut Window, &mut App) + 'static,
    ) -> bool {
        if !self.login_request_available() {
            return false;
        }
        let store = AppState::global(cx).store.clone();
        let hint = {
            let s = store.lock();
            s.credentials
                .iter()
                .find(|c| c.id == cred_id)
                .and_then(credential_card::login_disabled_hint)
        };
        if let Some(hint) = hint {
            super::show_operation_error(
                window,
                cx,
                t("登录失败"),
                hint,
                t("请编辑连接并补齐所需字段。"),
            );
            return false;
        }
        self.last_login_request = Some(std::time::Instant::now());
        self.logging_in = true;
        self.logging_in_id = Some(cred_id.clone());
        cx.notify();

        let mp = self.master_password.clone();

        #[cfg(test)]
        let simulated = self.simulated_launch.take();
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    #[cfg(test)]
                    if let Some(result) = simulated {
                        return result;
                    }
                    launch_connection(&store, &mp, cred_id)
                })
                .await;

            // 登录状态由主页面持有，发起请求的快捷窗口可能已经关闭。
            if this.update(window, |page, cx| {
                page.logging_in = false;
                page.logging_in_id = None;
                page.refresh(cx);
                cx.notify();
            }).is_err() {
                return;
            }

            let show_error = |window: &mut Window, cx: &mut App| {
                if let Err(e) = &result {
                    #[cfg(windows)]
                    if matches!(e, sap_backend::commands::CommandError::SapGuiNotFound) {
                        super::sap_gui_download::show_missing(window, cx);
                        return;
                    }
                    super::show_operation_error(
                        window,
                        cx,
                        t("登录失败"),
                        e.to_string(),
                        t("请先检查 SAP 窗口，再核对 GUI 安装和连接设置。"),
                    );
                }
            };
            // AsyncWindowContext 指向原始窗口，MainPage::update_in 则会选中主窗口。
            let delivered = window.update(|origin, cx| {
                show_error(origin, cx);
                completed(result.is_ok(), origin, cx);
            });
            if delivered.is_err() && result.is_err() {
                let _ = this.update_in(window, |_, main, cx| {
                    #[cfg(windows)]
                    crate::native_integration::show_main_window(main);
                    show_error(main, cx);
                });
            }
        })
        .detach();
        true
    }

    fn login_request_available(&self) -> bool {
        !self.logging_in
            && self
                .last_login_request
                .is_none_or(|at| at.elapsed() >= std::time::Duration::from_millis(900))
    }

    pub(super) fn open_or_login(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.login_request_available() {
            return;
        }
        if self
            .credentials
            .iter()
            .find(|cred| cred.id == id)
            .is_some_and(|cred| credential_card::login_disabled_hint(cred).is_some())
        {
            self.open_edit(id, window, cx);
        } else {
            self.login(id, window, cx);
        }
    }

    pub(super) fn toggle_simple_visibility(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_list_change(window, cx, "设置精简显示失败", move |store| {
            settings_cmd::update_settings(store, |settings| {
                if settings.hidden_in_simple.contains(&id) {
                    settings.hidden_in_simple.retain(|hidden| hidden != &id);
                } else {
                    settings.hidden_in_simple.push(id);
                }
            })
        });
    }

    pub(super) fn view_mode(&self) -> ViewMode {
        self.view_mode
    }

    pub(super) fn simple_visible_count(&self) -> usize {
        self.simple_visible.len()
    }

    fn update_simple_visible(&mut self) {
        self.simple_visible.clear();
        self.simple_visible.extend(self.credentials
            .iter()
            .enumerate()
            .filter_map(|(ix, cred)| (!self.hidden_in_simple.contains(&cred.id)).then_some(ix)));
    }

    fn handle_simple_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.focus_handle.is_focused(window) {
            return false;
        }
        let key = event.keystroke.key.as_str();
        if !matches!(key, "enter" | "arrowup" | "arrowdown") {
            return false;
        }
        let visible = &self.simple_visible;
        if visible.is_empty() {
            return false;
        }
        let current = visible
            .iter()
            .position(|&ix| Some(&self.credentials[ix].id) == self.simple_selection.as_ref())
            .unwrap_or(0);
        if key == "enter" {
            if !event.is_held {
                self.open_or_login(self.credentials[visible[current]].id.clone(), window, cx);
            }
        } else {
            let next = if key == "arrowup" {
                current.saturating_sub(1)
            } else {
                (current + 1).min(visible.len() - 1)
            };
            self.simple_selection = Some(self.credentials[visible[next]].id.clone());
            self.simple_scroll
                .scroll_to_item(next, ScrollStrategy::Nearest);
            cx.notify();
        }
        cx.stop_propagation();
        true
    }

    fn render_first_run(&self, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .id("first-run")
            .absolute()
            .inset_0()
            .overflow_y_scroll()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .items_center()
            .p_5()
            .bg(cx.theme().popover)
            .child(
                v_flex()
                    .w_full()
                    .max_w(px(490.))
                    .flex_none()
                    .mt_5()
                    .p_5()
                    .gap_4()
                    .rounded(px(12.))
                    .border_1()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .size_10()
                            .justify_center()
                            .rounded(px(10.))
                            .bg(cx.theme().list_active)
                            .child(
                                Icon::new(IconName::Layers)
                                    .size_5()
                                    .text_color(cx.theme().primary),
                            ),
                    )
                    .child(
                        div()
                            .text_size(px(22.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t("添加第一个 SAP 连接")),
                    )
                    .child(
                        div()
                            .text_size(px(13.))
                            .text_color(tokens::text_secondary(cx))
                            .child(t("可读取本机 SAP Logon、导入连接配置文件，或手动添加。")),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .flex_wrap()
                            .child(
                                Button::new("first-run-discover")
                                    .primary()
                                    .label(t("从本机 SAP GUI 获取"))
                                    .on_click(|_, window, cx| super::request_discovery(window, cx)),
                            )
                            .child(
                                Button::new("first-run-config")
                                    .outline()
                                    .label(t("导入连接配置"))
                                    .on_click(|_, window, cx| {
                                        super::sapconfig_page::pick_and_open(window, cx)
                                    }),
                            )
                            .child(
                                Button::new("first-run-manual")
                                    .outline()
                                    .label(t("手动添加"))
                                    .on_click(|_, window, cx| {
                                        super::open_credential_panel(None, window, cx)
                                    }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_simple(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let visible = &self.simple_visible;
        if !visible
            .iter()
            .any(|&ix| Some(&self.credentials[ix].id) == self.simple_selection.as_ref())
        {
            self.simple_selection = visible.first().map(|&ix| self.credentials[ix].id.clone());
        }
        let root = v_flex()
            .id("simple-workspace")
            .absolute()
            .inset_0()
            .bg(cx.theme().popover)
            .min_h_0()
            .items_stretch()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down));
        if visible.is_empty() {
            let all_archived = self.credentials.is_empty() && self.has_archived_connections;
            return root
                .child(
                    v_flex()
                        .p_5()
                        .gap_3()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(if all_archived {
                                    t("所有连接均已归档，可在「分组管理」恢复。")
                                } else {
                                    t("精简模式没有可见连接")
                                }),
                        )
                        .child(
                            Button::new("simple-show-connections")
                                .outline()
                                .label(if all_archived { t("分组管理") } else { t("选择要显示的连接") })
                                .on_click(move |_, window, cx| {
                                    if all_archived {
                                        super::request_open_group_manager(window, cx);
                                    } else {
                                        super::request_full_mode(window, cx);
                                    }
                                }),
                        ),
                )
                .into_any_element();
        }
        let page = cx.entity();
        let count = visible.len();
        root.pt_4()
            .child(
                uniform_list("simple-rows", count, move |range, _, cx| {
                    let state = page.read(cx);
                    let weak = page.downgrade();
                    range
                        .filter_map(|ix| state.credentials.get(*state.simple_visible.get(ix)?))
                        .map(|cred| {
                            div()
                                .w_full()
                                .px_4()
                                .pb_2()
                                .child(render_simple_row(
                                    cred,
                                    state.simple_selection.as_ref() == Some(&cred.id),
                                    state.logging_in,
                                    state.logging_in_id.as_deref() == Some(cred.id.as_str()),
                                    &weak,
                                    cx,
                                ))
                                .into_any_element()
                        })
                        .collect()
                })
                .track_scroll(&self.simple_scroll)
                .w_full()
                .flex_1()
                .min_h_0(),
            )
            .child(
                h_flex()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().secondary)
                    .text_size(px(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(if self.saving_list_change {
                        t("正在保存…")
                    } else {
                        t("双击系统登录")
                    }),
            )
            .vertical_scrollbar(&self.simple_scroll)
            .into_any_element()
    }

    /// 切换收藏
    pub fn toggle_favorite(
        &mut self,
        cred_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.save_list_change(window, cx, "收藏失败", move |store| {
            cred_cmd::toggle_favorite(store, cred_id).map(|_| ())
        });
    }

    /// 切换置顶（持久化到设置）
    pub fn toggle_pin(&mut self, cred_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.save_list_change(window, cx, "置顶失败", move |store| {
            settings_cmd::update_settings(store, |settings| {
                let pinned = &mut settings.pinned_credential_ids;
                if let Some(ix) = pinned.iter().position(|id| id == &cred_id) {
                    pinned.remove(ix);
                } else {
                    pinned.push(cred_id);
                }
            })
        });
    }

    pub(super) fn is_saving_list_change(&self) -> bool {
        self.saving_list_change
    }

    fn save_list_change(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        failure_title: &'static str,
        save: impl FnOnce(&sap_backend::Store) -> sap_backend::commands::CmdResult<()> + Send + 'static,
    ) {
        if self.saving_list_change {
            return;
        }
        self.saving_list_change = true;
        cx.notify();
        let store = AppState::global(cx).store.clone();
        cx.spawn_in(window, async move |this, window| {
            let result = window.background_executor().spawn(async move { save(&store) }).await;
            _ = this.update_in(window, |page, window, cx| {
                page.saving_list_change = false;
                if let Err(error) = result {
                    super::show_operation_error(
                        window,
                        cx,
                        t(failure_title),
                        error.to_string(),
                        t("请检查数据目录后重试。"),
                    );
                }
                page.refresh(cx);
            });
        })
        .detach();
    }

    /// 打开编辑表单（右侧面板，内部滚动，小窗口不丢底栏）
    pub fn open_edit(&mut self, cred_id: String, window: &mut Window, cx: &mut Context<Self>) {
        crate::ui::open_credential_panel(Some(cred_id), window, cx);
    }

    /// 复制凭据（副本）
    pub fn duplicate(&mut self, cred_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let store = AppState::global(cx).store.clone();
        let mp = self.master_password.clone();

        let cred = {
            let s = store.lock();
            s.credentials.iter().find(|c| c.id == cred_id).cloned()
        };
        let Some(mut c) = cred else {
            return;
        };

        // 显示名加"副本"后缀
        let base_name = c
            .display_name
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| c.connection_id.clone());
        c.display_name = Some(tf("{base_name} (副本)", &[&base_name.to_string()]));
        c.id = String::new();
        // v5 Consider #28：复制的是连接配置，不是实例状态。add_credential 会
        // 重置 id/时间戳/登录计数，但不会动收藏字段；继承 is_favorite 会让
        // 副本自动成为收藏且 favorite_order 与原凭据并列，收藏排序出现同序号。
        c.is_favorite = false;
        c.favorite_order = None;
        // 自动执行脚本指针同理：两个凭据挂同一个脚本文件不符合直觉
        c.script_path = None;
        // 解密原密码为明文，交由 add_credential 重新加密
        if !c.encrypted_password.is_empty() {
            match sap_backend::storage::decrypt_credential_password(
                &store.lock(),
                &mp,
                &c.encrypted_password,
            ) {
                Ok(pw) => {
                    c.password = pw;
                    c.encrypted_password = String::new();
                }
                Err(e) => {
                    window.push_notification(tf("复制失败：{e}", &[&e.to_string()]), cx);
                    return;
                }
            }
        }

        match cred_cmd::add_credential(&store, &mp, c) {
            Ok(_) => {
                self.refresh(cx);
                window.push_notification(t("已创建凭据副本"), cx);
            }
            Err(e) => window.push_notification(tf("复制失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 复制解密后的密码到剪贴板（按设置自动清空；成功后卡片显示 ✓ 1.5 秒）
    pub fn copy_password(&mut self, cred_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let store = AppState::global(cx).store.clone();
        let mp = self.master_password.clone();
        let seconds = {
            let s = store.lock();
            s.settings.clipboard_clear_seconds
        };
        let copied_cred_id = cred_id.clone();

        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move { cred_cmd::get_decrypted_password(&store, &mp, cred_id) })
                .await;

            match result {
                Ok(pw) if !pw.is_empty() => {
                    // 写入失败如实报告：用户若拿旧剪贴板内容反复登录可能锁账户
                    let copy_result =
                        arboard::Clipboard::new().and_then(|mut cb| cb.set_text(pw.clone()));
                    let marked = copied_cred_id.clone();
                    _ = this.update_in(window, |page: &mut Self, window, cx| {
                        match copy_result {
                            Ok(()) => {
                                // 卡片 ✓ 原地反馈 + 全局通知双通道
                                page.copied_id = Some(marked);
                                window.push_notification(t("密码已复制到剪贴板"), cx);
                            }
                            Err(e) => window
                                .push_notification(tf("复制密码失败：{e}", &[&e.to_string()]), cx),
                        }
                        cx.notify();
                    });
                    // 1.5s 后清除 ✓（期间复制了其他凭据则保留新标记）
                    window
                        .background_executor()
                        .timer(std::time::Duration::from_secs_f64(1.5))
                        .await;
                    _ = this.update_in(window, |page: &mut Self, _, cx| {
                        if page.copied_id.as_deref() == Some(copied_cred_id.as_str()) {
                            page.copied_id = None;
                            cx.notify();
                        }
                    });
                    // 自动清空（内容未被覆盖时）
                    if seconds > 0 {
                        window
                            .background_executor()
                            .timer(std::time::Duration::from_secs(seconds as u64))
                            .await;
                        if let Ok(mut cb) = arboard::Clipboard::new() {
                            if let Ok(cur) = cb.get_text() {
                                if cur == pw {
                                    let _ = cb.set_text(String::new());
                                }
                            }
                        }
                    }
                }
                Ok(_) => {
                    _ = this.update_in(window, |_: &mut Self, window, cx| {
                        window.push_notification(t("该凭据未设置密码"), cx);
                    });
                }
                Err(e) => {
                    _ = this.update_in(window, |_: &mut Self, window, cx| {
                        window.push_notification(tf("复制密码失败：{e}", &[&e.to_string()]), cx);
                    });
                }
            }
        })
        .detach();
    }

    /// 删除凭据（通知带撤销按钮）
    pub fn delete_credential(
        &mut self,
        cred_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let store = AppState::global(cx).store.clone();
        let saved = {
            let s = store.lock();
            s.credentials.iter().find(|c| c.id == cred_id).cloned()
        };
        let Some(saved) = saved else { return };

        match cred_cmd::delete_credential(&store, cred_id.clone()) {
            Ok(()) => {
                self.refresh(cx);
                Self::push_delete_undo_notification(
                    vec![saved],
                    store,
                    cx.entity().downgrade(),
                    window,
                    cx,
                );
            }
            Err(e) => window.push_notification(tf("删除失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 删除通知（带撤销按钮）
    fn push_delete_undo_notification(
        saved: Vec<Credential>,
        store: sap_backend::Store,
        weak: WeakEntity<Self>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let display = if saved.len() == 1 {
            let name = saved[0]
                .display_name
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| saved[0].connection_id.clone());
            tf("已删除「{name}」", &[&name.to_string()])
        } else {
            tf("已删除 {} 个凭据", &[&(saved.len()).to_string()])
        };

        window.push_notification(
            Notification::new().title(display).action(move |_, _, _| {
                let store = store.clone();
                let weak = weak.clone();
                let saved = saved.clone();
                Button::new("undo-delete")
                    .ghost()
                    .small()
                    .label(t("撤销"))
                    .on_click(move |_, window, cx| {
                        match cred_cmd::restore_credentials(&store, saved.clone()) {
                            Ok(n) if n > 0 => {
                                window.push_notification(t("已恢复该凭据"), cx);
                                if let Some(page) = weak.upgrade() {
                                    page.update(cx, |p, cx| p.refresh(cx));
                                }
                            }
                            _ => {
                                window.push_notification(t("恢复失败"), cx);
                            }
                        }
                    })
            }),
            cx,
        );
    }

    // === 批量操作（对应 Tauri 版批量工具栏） ===

    /// 批量登录（逐条执行，间隔取设置）；信息缺失的凭据自动跳过并提示
    pub fn batch_login(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        if !self.login_request_available() {
            return;
        }
        if crate::preview_mode() {
            super::show_operation_error(
                window,
                cx,
                t("隔离预览"),
                t("预览模式不会启动 SAP GUI。").into(),
                t("可使用单条连接验证模拟登录反馈。"),
            );
            return;
        }
        // 与单条登录同一守卫：缺失关键信息的凭据不发起，避免整批被单个失败拖住
        let (ids, skipped) = {
            let store = AppState::global(cx).store.clone();
            let s = store.lock();
            let mut by_id = HashMap::with_capacity(s.credentials.len());
            for cred in &s.credentials {
                by_id.entry(cred.id.as_str()).or_insert(cred);
            }
            let mut ok = Vec::with_capacity(ids.len());
            let mut skipped = 0usize;
            for id in ids {
                let disabled = by_id.get(id.as_str()).copied().and_then(credential_card::login_disabled_hint).is_some();
                if disabled {
                    skipped += 1;
                } else {
                    ok.push(id);
                }
            }
            (ok, skipped)
        };
        if ids.is_empty() {
            super::show_operation_error(
                window,
                cx,
                t("批量登录中断"),
                t("所选凭据均缺少登录信息").into(),
                t("请编辑连接并补齐所需字段。"),
            );
            return;
        }
        if skipped > 0 {
            window.push_notification(
                tf("已跳过 {n} 个信息缺失的凭据", &[&skipped.to_string()]),
                cx,
            );
        }
        self.logging_in = true;
        self.last_login_request = Some(std::time::Instant::now());
        let count = ids.len();
        cx.notify();

        let store = AppState::global(cx).store.clone();
        let mp = self.master_password.clone();
        let interval = {
            let s = store.lock();
            s.settings.batch_login_interval as u64
        };
        window.push_notification(
            tf("开始批量登录 {count} 个凭据…", &[&count.to_string()]),
            cx,
        );

        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move { cred_cmd::batch_login(&store, &mp, ids, interval) })
                .await;

            _ = this.update_in(window, |page: &mut Self, window, cx| {
                page.logging_in = false;
                page.clear_selection(cx);
                match result {
                    Ok(n) => window
                        .push_notification(tf("已发起 {n} 条 SAP 登录", &[&n.to_string()]), cx),
                    Err(e) => {
                        // 部分请求可能已启动 SAP GUI，先检查窗口再决定如何重试。
                        super::show_operation_error(
                            window,
                            cx,
                            t("批量登录中断"),
                            e.to_string(),
                            t("部分会话可能已打开。请检查 SAP 窗口后再决定是否重试。"),
                        );
                    }
                }
                page.refresh(cx);
            });
        })
        .detach();
    }

    /// 批量收藏 / 取消收藏
    pub fn batch_favorite(&mut self, favorite: bool, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        match cred_cmd::batch_favorite(&store, ids, favorite) {
            Ok(n) => {
                window.push_notification(
                    if favorite {
                        tf("已收藏 {n} 个凭据", &[&n.to_string()])
                    } else {
                        tf("已取消收藏 {n} 个凭据", &[&n.to_string()])
                    },
                    cx,
                );
                self.refresh(cx);
            }
            Err(e) => window.push_notification(tf("操作失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 批量移动到分组
    pub fn batch_move(&mut self, group_id: String, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        // 空分组 ID → 默认分组
        let target = if group_id.is_empty() {
            let s = store.lock();
            sap_backend::storage::get_default_group_id(&s).unwrap_or_else(|| group_id.clone())
        } else {
            group_id
        };
        match cred_cmd::batch_move_to_group(&store, ids, target) {
            Ok(n) => {
                window.push_notification(tf("已移动 {n} 个凭据", &[&n.to_string()]), cx);
                self.clear_selection(cx);
                self.refresh(cx);
            }
            Err(e) => window.push_notification(tf("移动失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 批量设置登录语言（ZH / EN / JA）
    pub fn batch_set_language(
        &mut self,
        language: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        match cred_cmd::batch_set_language(&store, ids, language) {
            Ok(n) => {
                window.push_notification(tf("已更新 {n} 个凭据的语言", &[&n.to_string()]), cx);
                self.clear_selection(cx);
                self.refresh(cx);
            }
            Err(e) => window.push_notification(tf("操作失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 批量设置环境分类（production / test / development / configuration / 未分类）
    pub fn batch_set_environment(
        &mut self,
        environment: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        match cred_cmd::batch_set_environment(&store, ids, environment) {
            Ok(n) => {
                window.push_notification(tf("已更新 {n} 个凭据的环境分类", &[&n.to_string()]), cx);
                self.clear_selection(cx);
                self.refresh(cx);
            }
            Err(e) => window.push_notification(tf("操作失败：{e}", &[&e.to_string()]), cx),
        }
    }

    /// 批量分享连接信息（不含密码，逐条写入剪贴板）
    pub fn batch_share(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        // v5 Should #11：后端把所有文本拼成一段一次写入剪贴板；此前逐条
        // share_credential 互相覆盖，剪贴板只剩最后一条却报「已分享 N 个」。
        match cred_cmd::share_credentials_batch(&store, ids) {
            Ok((ok, fail)) => window.push_notification(
                tf(
                    "已分享 {ok} 个连接信息到剪贴板（失败 {fail} 个）",
                    &[&ok.to_string(), &fail.to_string()],
                ),
                cx,
            ),
            Err(e) => window.push_notification(tf("批量分享失败：{e}", &[&e.to_string()]), cx),
        }
        self.clear_selection(cx);
    }

    /// 批量删除（通知带撤销）
    pub fn batch_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.selected_ids();
        if ids.is_empty() {
            return;
        }
        let store = AppState::global(cx).store.clone();
        let snapshot: Vec<Credential> = {
            let s = store.lock();
            s.credentials
                .iter()
                .filter(|c| ids.contains(&c.id))
                .cloned()
                .collect()
        };
        let mut failed_ids: Vec<String> = Vec::new();
        for id in &ids {
            if cred_cmd::delete_credential(&store, id.clone()).is_err() {
                failed_ids.push(id.clone());
            }
        }
        self.clear_selection(cx);
        self.refresh(cx);
        // 撤销快照只含真正删除成功的条目：
        // 失败项若进入 undo，恢复时会把未删除的凭据二次添加（重复凭据）
        let deleted: Vec<Credential> = snapshot
            .into_iter()
            .filter(|c| !failed_ids.contains(&c.id))
            .collect();
        if !deleted.is_empty() {
            Self::push_delete_undo_notification(
                deleted,
                store,
                cx.entity().downgrade(),
                window,
                cx,
            );
        }
        if !failed_ids.is_empty() {
            let failed = failed_ids.len();
            window.push_notification(tf("{failed} 个凭据删除失败", &[&failed.to_string()]), cx);
        }
    }

    // === 渲染 ===

    /// 当前选中分组的显示名
    fn current_group_label(&self) -> String {
        match self.selected_group.as_deref() {
            None => t("全部").to_string(),
            Some("favorites") => t("收藏").to_string(),
            Some("recent") => t("最近登录").to_string(),
            Some(gid) => self
                .groups
                .iter()
                .find(|g| g.id == gid)
                .map(group_display_name)
                .unwrap_or_else(|| t("全部").to_string()),
        }
    }

    /// 分组下拉：Popover 自绘弹层
    ///
    /// 结构：顶部固定项（全部/收藏）+ 系统分组分区 + 自定义分组分区，
    /// 分区头可点击折叠（状态存 MainPage，会话内记忆）；每项带数量徽标。
    /// 宽窗的管理入口位于侧栏，窄窗将入口放入此弹层。触发器 flex_1 与搜索框等宽；
    /// 弹层 TopLeft 向下展开，顶端低于分组行（同 Tauri 版）。
    /// 弹层宽度跟随触发器：容器 on_prepaint 实测宽度存 group_pop_width
    /// （每帧更新、不 notify 防循环），content 闭包读取后设 panel 宽
    /// （同 gpui-kit Select 的 menu_width=Auto 机制），下限 220px 兜底。
    fn render_group_select(&self, show_manage: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let trigger_watcher = cx.entity();
        let weak = cx.entity().downgrade();

        // 触发器标签：过长分组名截断（按钮不自动截断）
        let current_label = self.current_group_label();
        let short_label = if current_label.chars().count() > 12 {
            let s: String = current_label.chars().take(12).collect();
            format!("{s}…")
        } else {
            current_label.clone()
        };
        let trigger_label = format!("{short_label} · {}", self.filtered.len());

        div()
            .flex_1()
            .min_w_0()
            .overflow_hidden()
            .rounded(px(super::tokens::R_INNER))
            .on_prepaint(move |bounds, _, cx| {
                trigger_watcher.update(cx, |page, _| {
                    page.group_pop_width = f32::from(bounds.size.width);
                });
            })
            .child(
                Popover::new("group-popover")
                    // 抵消 popover_style 自带 p_3（左右共 24px+边框），否则弹层
                    // 总宽 = panel 宽 + 26px，比触发器宽出一截
                    .p_0()
                    .anchor(Anchor::TopLeft)
                    .trigger(
                        Button::new("group-select-trigger")
                            .secondary()
                            .small()
                            .icon(IconName::FolderInput)
                            .dropdown_caret(true)
                            .label(trigger_label)
                            .tooltip(t("分组筛选"))
                            .w_full(),
                    )
                    .content(move |_, _, cx| {
                        let pop_state = cx.entity();
                        let weak = weak.clone();
                        let Some(page) = weak.upgrade() else {
                            return div().into_any_element();
                        };
                        let (hover_bg, muted, primary) = {
                            let th = cx.theme();
                            (th.secondary, th.muted_foreground, th.primary)
                        };

                        // 读取 MainPage 当前状态（作用域结束只保留计算结果）
                        struct Row {
                            id: String,
                            name: String,
                            count: usize,
                        }
                        let (
                            sel,
                            all_count,
                            fav_count,
                            recent_count,
                            sys_rows,
                            custom_rows,
                            collapsed_system,
                            collapsed_custom,
                            pop_w,
                        ) = {
                            let p = page.read(cx);
                            let mut by_env = HashMap::new();
                            let mut by_group = HashMap::new();
                            let mut fav_count = 0;
                            let mut recent_count = 0;
                            for cred in &p.credentials {
                                *by_env.entry(cred.environment.as_str()).or_insert(0) += 1;
                                if let Some(group_id) = cred.group_id.as_deref() {
                                    *by_group.entry(group_id).or_insert(0) += 1;
                                }
                                fav_count += usize::from(cred.is_favorite);
                                recent_count += usize::from(within_recent_days(cred, p.recent_days));
                            }
                            let row = |g: &Group| Row {
                                id: g.id.clone(),
                                name: group_display_name(g),
                                count: if let Some(env) = system_group_env(&g.id) {
                                    by_env.get(env).copied().unwrap_or(0)
                                } else if p.default_group_id.as_deref() == Some(g.id.as_str()) {
                                    p.credentials.len()
                                } else {
                                    by_group.get(g.id.as_str()).copied().unwrap_or(0)
                                },
                            };
                            (
                                p.selected_group.clone(),
                                p.credentials.len(),
                                fav_count,
                                recent_count,
                                p.groups
                                    .iter()
                                    .filter(|g| g.is_system || g.is_default)
                                    .map(row)
                                    .collect::<Vec<Row>>(),
                                p.groups
                                    .iter()
                                    .filter(|g| !g.is_system && !g.is_default)
                                    .map(row)
                                    .collect::<Vec<Row>>(),
                                p.collapsed_system,
                                p.collapsed_custom,
                                p.group_pop_width.max(220.0),
                            )
                        };

                        // 弹层面板：与触发器同宽（实测宽度，下限 220px 兜底）；
                        // px_1 给 hover 行留 4px 边距（外层 p_3 已被 p_0 抵消）；
                        // 可滚动（分组多时不撑爆窗口）+ 滚动条指示
                        let gm_scroll = page.read(cx).group_menu_scroll.clone();
                        // 滚动条姿势与凭据列表一致：overlay 挂不滚动的外层锚，
                        // 滚动的是内容容器（挂自身会随内容一起位移）
                        let mut panel = v_flex()
                            .id("group-menu")
                            .w(px(pop_w))
                            .px_1()
                            .max_h(px(420.))
                            .overflow_y_scroll()
                            .track_scroll(&gm_scroll)
                            .py_1();

                        // 顶部固定项：全部 / 收藏（点击选中并关闭弹层）
                        panel = panel.child(group_menu_row(
                            "group-item-all".into(),
                            t("全部").to_string(),
                            all_count,
                            sel.is_none(),
                            {
                                let weak = weak.clone();
                                let pop = pop_state.clone();
                                move |_, window, cx| {
                                    let _ = weak.update(cx, |page, cx| {
                                        page.selected_group = None;
                                        page.refilter();
                                        cx.notify();
                                    });
                                    pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }
                            },
                            hover_bg,
                            muted,
                            primary,
                        ));
                        panel = panel.child(group_menu_row(
                            "group-item-fav".into(),
                            t("收藏").to_string(),
                            fav_count,
                            sel.as_deref() == Some("favorites"),
                            {
                                let weak = weak.clone();
                                let pop = pop_state.clone();
                                move |_, window, cx| {
                                    let _ = weak.update(cx, |page, cx| {
                                        page.selected_group = Some("favorites".to_string());
                                        page.refilter();
                                        cx.notify();
                                    });
                                    pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }
                            },
                            hover_bg,
                            muted,
                            primary,
                        ));
                        // B 入口：「最近登录」虚拟分组（跨自建分组，仅 N 天内登录过的）
                        panel = panel.child(group_menu_row(
                            "group-item-recent".into(),
                            t("最近登录").to_string(),
                            recent_count,
                            sel.as_deref() == Some("recent"),
                            {
                                let weak = weak.clone();
                                let pop = pop_state.clone();
                                move |_, window, cx| {
                                    let _ = weak.update(cx, |page, cx| {
                                        page.selected_group = Some("recent".to_string());
                                        page.refilter();
                                        cx.notify();
                                    });
                                    pop.update(cx, |s, cx| s.dismiss(window, cx));
                                }
                            },
                            hover_bg,
                            muted,
                            primary,
                        ));

                        // 系统分组分区（头可折叠，点击不关闭弹层）
                        panel = panel.child(group_menu_section(
                            "group-sec-system",
                            t("系统分组").to_string(),
                            collapsed_system,
                            {
                                let weak = weak.clone();
                                move |_, _, cx| {
                                    let _ = weak.update(cx, |page, cx| {
                                        page.collapsed_system = !page.collapsed_system;
                                        cx.notify();
                                    });
                                }
                            },
                            hover_bg,
                            muted,
                        ));
                        if !collapsed_system {
                            for g in &sys_rows {
                                panel = panel.child(group_menu_row(
                                    format!("group-item-{}", g.id),
                                    g.name.clone(),
                                    g.count,
                                    sel.as_deref() == Some(g.id.as_str()),
                                    {
                                        let weak = weak.clone();
                                        let pop = pop_state.clone();
                                        let gid = g.id.clone();
                                        move |_, window, cx| {
                                            let _ = weak.update(cx, |page, cx| {
                                                page.selected_group = Some(gid.clone());
                                                page.refilter();
                                                cx.notify();
                                            });
                                            pop.update(cx, |s, cx| s.dismiss(window, cx));
                                        }
                                    },
                                    hover_bg,
                                    muted,
                                    primary,
                                ));
                            }
                        }

                        // 自定义分组分区（头可折叠）
                        panel = panel.child(group_menu_section(
                            "group-sec-custom",
                            t("自定义分组").to_string(),
                            collapsed_custom,
                            {
                                let weak = weak.clone();
                                move |_, _, cx| {
                                    let _ = weak.update(cx, |page, cx| {
                                        page.collapsed_custom = !page.collapsed_custom;
                                        cx.notify();
                                    });
                                }
                            },
                            hover_bg,
                            muted,
                        ));
                        if collapsed_custom {
                            // 折叠时不渲染条目
                        } else if custom_rows.is_empty() {
                            panel = panel.child(
                                div()
                                    .px_2()
                                    .py_1()
                                    .pl(px(22.))
                                    .text_size(px(super::tokens::TS_XS))
                                    .text_color(muted)
                                    .child(t("暂无自定义分组")),
                            );
                        } else {
                            for g in &custom_rows {
                                panel = panel.child(group_menu_row(
                                    format!("group-item-{}", g.id),
                                    g.name.clone(),
                                    g.count,
                                    sel.as_deref() == Some(g.id.as_str()),
                                    {
                                        let weak = weak.clone();
                                        let pop = pop_state.clone();
                                        let gid = g.id.clone();
                                        move |_, window, cx| {
                                            let _ = weak.update(cx, |page, cx| {
                                                page.selected_group = Some(gid.clone());
                                                page.refilter();
                                                cx.notify();
                                            });
                                            pop.update(cx, |s, cx| s.dismiss(window, cx));
                                        }
                                    },
                                    hover_bg,
                                    muted,
                                    primary,
                                ));
                            }
                        }

                        if show_manage {
                            let pop = pop_state.clone();
                            panel = panel.child(Button::new("group-menu-manage")
                                .ghost().label(t("管理分组"))
                                .on_click(move |_, window, cx| {
                                    pop.update(cx, |state, cx| state.dismiss(window, cx));
                                    super::request_open_group_manager(window, cx);
                                }));
                        }
                        // 外层锚容器：不滚动，承载滚动条 overlay（inset_0 = 可视区）
                        v_flex()
                            .relative()
                            .vertical_scrollbar(&gm_scroll)
                            .child(panel)
                            .into_any_element()
                    }),
            )
    }

    fn render_sidebar(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let mut sidebar = v_flex()
            .id("connections-sidebar")
            .debug_selector(|| "connections-sidebar".into())
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .min_h_0()
            .overflow_y_scroll()
            .px_3()
            .py_4()
            .gap_1()
            .bg(cx.theme().sidebar)
            .border_r_1()
            .border_color(cx.theme().border);

        let selected_group = self.selected_group.as_deref();
        let mut favorites = 0;
        let mut recent = 0;
        let mut by_env = HashMap::new();
        for cred in &self.credentials {
            favorites += usize::from(cred.is_favorite);
            recent += usize::from(within_recent_days(cred, self.recent_days));
            if credential_in_group(
                cred, selected_group, self.default_group_id.as_deref(), self.recent_days,
            ) {
                *by_env.entry(cred.environment.as_str()).or_insert(0) += 1;
            }
        }
        let groups = [
            (None, t("全部连接"), IconName::Layers, self.credentials.len()),
            (Some("favorites"), t("收藏"), IconName::Star, favorites),
            (Some("recent"), t("最近使用"), IconName::Clock, recent),
        ];
        for (id, label, icon, count) in groups {
            let active = self.selected_group.as_deref() == id;
            sidebar = sidebar.child(
                self.nav_row(id.unwrap_or("all"), label, Some(icon), count, active, window, cx)
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.selected_group = id.map(str::to_owned);
                        page.env_filter = None;
                        page.refilter();
                        cx.notify();
                    })),
            );
        }
        sidebar = sidebar.child(
            div().mt_3().mb_1().px_2().text_size(px(tokens::TS_BASE))
                .text_color(cx.theme().muted_foreground).child(t("环境")),
        );
        // 环境是分组之上的二次筛选，数量按当前分组统计。
        for (env, label) in environment_choices() {
            let count = by_env.get(env).copied().unwrap_or(0);
            let active = self.env_filter.as_deref() == Some(env);
            sidebar = sidebar.child(
                self.nav_row(env, label, None, count, active, window, cx)
                    .on_click(cx.listener(move |page, _, _, cx| {
                        page.env_filter = (!active).then(|| env.to_owned());
                        page.refilter();
                        cx.notify();
                    })),
            );
        }
        sidebar
            .child(div().mt_3().flex_none().w_full().flex().child(self.render_group_select(false, cx)))
            .child(Button::new("sidebar-manage-groups").ghost().icon(IconName::FolderInput)
                .label(t("管理分组"))
                .on_click(|_, window, cx| super::request_open_group_manager(window, cx)))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn nav_row(
        &self,
        key: &'static str,
        label: &'static str,
        icon: Option<IconName>,
        count: usize,
        active: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let focus = window.use_keyed_state(
            SharedString::from(format!("sidebar-focus-{key}")), cx,
            |_, cx| cx.focus_handle().tab_stop(true),
        ).read(cx).clone();
        let hover_bg = cx.theme().popover;
        let marker = match icon {
            Some(icon) => Icon::new(icon).size_4().into_any_element(),
            None => h_flex().w_4().justify_center().child(
                div().size(px(8.)).rounded_full().bg(tokens::env_dot_color(key)),
            ).into_any_element(),
        };
        h_flex()
            .id(SharedString::from(format!("sidebar-{key}")))
            .debug_selector(move || format!("sidebar-{key}").into())
            .track_focus(&focus)
            .flex_none()
            .h(px(36.))
            .px_2()
            .gap_2()
            .rounded(cx.theme().radius)
            .cursor_pointer()
            .text_size(px(tokens::TS_MD))
            .when(active, |row| row.bg(cx.theme().list_active)
                .font_weight(FontWeight::SEMIBOLD))
            .when(!active, |row| row.hover(move |style| style.bg(hover_bg)))
            .when(focus.is_focused(window), |row| row.focus_ring_style(window, cx))
            .child(marker)
            .child(div().flex_1().min_w_0().truncate().child(label))
            .child(div().text_size(px(tokens::TS_BASE))
                .text_color(cx.theme().muted_foreground).child(count.to_string()))
    }

    fn environment_menu(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let selected = self.env_filter.clone();
        let weak = cx.weak_entity();
        let label = selected.as_deref().map(|env| {
            credential_card::env_label(env).unwrap_or_else(|| t("未分类"))
        }).unwrap_or_else(|| t("全部环境"));
        Button::new("environment-menu").secondary().small().label(label).dropdown_caret(true)
            .dropdown_menu(move |mut menu, _, _| {
                let choices = std::iter::once((None, t("全部环境"))).chain(
                    environment_choices().into_iter().map(|(key, title)| (Some(key), title)),
                );
                for (key, title) in choices {
                    let page = weak.clone();
                    menu = menu.item(PopupMenuItem::new(title).checked(key == selected.as_deref())
                        .on_click(move |_, _, cx| {
                            if let Some(page) = page.upgrade() {
                                page.update(cx, |page, cx| {
                                    page.env_filter = key.map(str::to_owned);
                                    page.refilter();
                                    cx.notify();
                                });
                            }
                        }));
                }
                menu
            })
    }

    /// 排序下拉：默认 / 常用 / 最近登录 / 名称
    fn render_sort_select(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let current = self.sort_by;
        let weak = cx.entity().downgrade();
        Button::new("sort-select")
            .secondary()
            .small()
            .icon(IconName::ArrowUpDown)
            .label(current.label())
            .tooltip(t("排序方式"))
            .dropdown_menu(move |menu, _, _| {
                let weak = weak.clone();
                let mut menu = menu.label(t("排序方式"));
                for key in [
                    SortBy::Default,
                    SortBy::Frequently,
                    SortBy::Recent,
                    SortBy::Name,
                ] {
                    let checked = key == current;
                    let weak = weak.clone();
                    menu = menu.item(PopupMenuItem::new(key.label()).checked(checked).on_click(
                        move |_, _, cx| {
                            if let Some(page) = weak.upgrade() {
                                page.update(cx, |page, cx| {
                                    page.sort_by = key;
                                    page.refilter();
                                    cx.notify();
                                });
                            }
                        },
                    ));
                }
                menu
            })
            .anchor(Anchor::BottomLeft)
    }

    /// 批量操作栏（底部居中浮动胶囊，参考 Tauri 版 batch-toolbar）
    ///
    /// 改造要点：
    /// - absolute 浮动定位，不占列表行高（原版贴底横条会少看一条凭据）
    /// - 胶囊圆角 + 白底 + 边框，浮在主界面灰底上层次清晰
    /// - 分组分隔竖线：计数 | 全选 + 中间操作 | 取消选择
    /// - 计数用 primary 色强调；主操作（登录）primary 按钮；删除 danger ghost
    fn render_batch_bar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let count = self.selected.len();
        let weak = cx.entity().downgrade();
        // 批量设置语言 / 环境弹层各持一份 weak（move 闭包独占捕获，不能与移动弹层共用）
        let weak_lang = weak.clone();
        let weak_env = weak.clone();

        // 外层：absolute 浮动定位 + 水平居中（w_full 占满父宽，justify_center 让胶囊居中）
        // 内层：胶囊本体（rounded_full + 白底 + 边框）；max_w_full + min_w_0
        // 防止窄窗口下内容比窗口宽时向两侧溢出被裁切（截图问题）
        h_flex()
            .absolute()
            .bottom(px(18.))
            .left_0()
            .w_full()
            .justify_center()
            .px_2()
            .child(
                h_flex()
                    .items_center()
                    .gap(px(2.))
                    .max_w_full()
                    .min_w_0()
                    .h(px(40.))
                    .px(px(10.))
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().popover)
                    // 计数（primary 色强调，窄窗口下缩短文案）
                    .child(
                        div()
                            .flex_none()
                            .text_size(px(super::tokens::TS_SM))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().primary)
                            .child(tf("已选 {count}", &[&count.to_string()])),
                    )
                    // 分组分隔竖线 1：计数 | 全选 + 中间操作
                    .child(div().w(px(1.)).h_5().bg(cx.theme().border))
                    .child(
                        Button::new("batch-select-all")
                            .ghost()
                            .small()
                            .icon(IconName::CheckCheck)
                            .tooltip(t("全选 / 取消全选"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.toggle_select_all(cx);
                            })),
                    )
                    .child(
                        Button::new("batch-login")
                            .primary()
                            .small()
                            .icon(IconName::LogIn)
                            .tooltip(t("批量登录（逐条执行）"))
                            .disabled(self.logging_in)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.batch_login(window, cx);
                            })),
                    )
                    .child(
                        Button::new("batch-favorite")
                            .ghost()
                            .small()
                            .icon(IconName::Star)
                            .tooltip(t("批量收藏"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.batch_favorite(true, window, cx);
                            })),
                    )
                    .child(
                        Button::new("batch-unfavorite")
                            .ghost()
                            .small()
                            .icon(IconName::StarOff)
                            .tooltip(t("批量取消收藏"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.batch_favorite(false, window, cx);
                            })),
                    )
                    .child(
                        // 批量设置语言：固定 3 项（中/英/日），无需滚动；
                        // BottomRight 向上弹出（与批量移动一致，批量栏贴窗口底部）
                        Popover::new("batch-lang-popover")
                            .p_0()
                            .anchor(Anchor::BottomRight)
                            .trigger(
                                Button::new("batch-lang")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Languages)
                                    .tooltip(t("设置语言")),
                            )
                            .content(move |_, _, cx| {
                                let pop = cx.entity();
                                let hover_bg = cx.theme().secondary;
                                let mut panel =
                                    v_flex().id("batch-lang-menu").w(px(180.)).px_1().py_1();
                                for v in LANG_CODES {
                                    let weak = weak_lang.clone();
                                    let pop = pop.clone();
                                    panel = panel.child(
                                        h_flex()
                                            .id(format!("bl-row-{v}"))
                                            .items_center()
                                            .px_2()
                                            .py(px(6.))
                                            .rounded(px(super::tokens::R_INNER))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .active(move |s| s.bg(hover_bg.darken(0.08)))
                                            .on_click(move |_, window, cx| {
                                                if let Some(page) = weak.upgrade() {
                                                    let lang = v.to_string();
                                                    page.update(cx, |page, cx| {
                                                        page.batch_set_language(lang, window, cx);
                                                    });
                                                }
                                                pop.update(cx, |s, cx| s.dismiss(window, cx));
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(super::tokens::TS_SM))
                                                    .child(format!("{} ({v})", language_label(v))),
                                            ),
                                    );
                                }
                                panel.into_any_element()
                            }),
                    )
                    .child(
                        // 批量设置环境分类：固定 5 项（含未分类），无需滚动；
                        // BottomRight 向上弹出（与批量移动一致）
                        Popover::new("batch-env-popover")
                            .p_0()
                            .anchor(Anchor::BottomRight)
                            .trigger(
                                Button::new("batch-env")
                                    .ghost()
                                    .small()
                                    .icon(IconName::Building2)
                                    .tooltip(t("设置环境分类")),
                            )
                            .content(move |_, _, cx| {
                                let pop = cx.entity();
                                let hover_bg = cx.theme().secondary;
                                let mut panel =
                                    v_flex().id("batch-env-menu").w(px(180.)).px_1().py_1();
                                for v in ENV_CODES {
                                    // 空串（未分类）行 id 用 none 占位，避免空 ElementId
                                    let key = if v.is_empty() { "none" } else { v };
                                    let weak = weak_env.clone();
                                    let pop = pop.clone();
                                    panel = panel.child(
                                        h_flex()
                                            .id(format!("be-row-{key}"))
                                            .items_center()
                                            .px_2()
                                            .py(px(6.))
                                            .rounded(px(super::tokens::R_INNER))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .active(move |s| s.bg(hover_bg.darken(0.08)))
                                            .on_click(move |_, window, cx| {
                                                if let Some(page) = weak.upgrade() {
                                                    let env = v.to_string();
                                                    page.update(cx, |page, cx| {
                                                        page.batch_set_environment(env, window, cx);
                                                    });
                                                }
                                                pop.update(cx, |s, cx| s.dismiss(window, cx));
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(super::tokens::TS_SM))
                                                    .child(environment_label(v)),
                                            ),
                                    );
                                }
                                panel.into_any_element()
                            }),
                    )
                    .child(
                        // 移动到分组（Popover 自绘弹层）：PopupMenu 无限高，分组多时
                        // 弹出菜单超出窗口下缘被裁切（用户反馈）→ Popover 固定宽 +
                        // 限高 320px 滚动（同 render_group_select 成熟做法）；
                        // BottomRight 向上弹出（批量栏贴窗口底部，向下会出窗）
                        Popover::new("batch-move-popover")
                            .p_0()
                            .anchor(Anchor::BottomRight)
                            .trigger(
                                Button::new("batch-move")
                                    .ghost()
                                    .small()
                                    .icon(IconName::FolderInput)
                                    .tooltip(t("移动到分组")),
                            )
                            .content(move |_, _, cx| {
                                let pop = cx.entity();
                                let weak = weak.clone();
                                let Some(page) = weak.upgrade() else {
                                    return div().into_any_element();
                                };
                                // 每次渲染读取最新分组列表（首项 = 默认分组）
                                let rows: Vec<(String, String)> = {
                                    let p = page.read(cx);
                                    let mut opts =
                                        vec![("".to_string(), t("默认分组").to_string())];
                                    for g in &p.groups {
                                        if !g.is_system && !g.is_default {
                                            opts.push((g.id.clone(), g.group_name.clone()));
                                        }
                                    }
                                    opts
                                };
                                let hover_bg = cx.theme().secondary;
                                let bm_scroll = page.read(cx).batch_move_scroll.clone();
                                // 滚动条挂外层锚（与凭据列表一致），滚动容器不再自挂
                                let mut panel = v_flex()
                                    .id("batch-move-menu")
                                    .w(px(220.))
                                    .px_1()
                                    .py_1()
                                    .max_h(px(320.))
                                    .overflow_y_scroll()
                                    .track_scroll(&bm_scroll);
                                for (gid, name) in rows.into_iter() {
                                    let weak = weak.clone();
                                    let pop = pop.clone();
                                    panel = panel.child(
                                        h_flex()
                                            .id(format!("bm-row-{}", gid))
                                            .items_center()
                                            .px_2()
                                            .py(px(6.))
                                            .rounded(px(super::tokens::R_INNER))
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .active(move |s| s.bg(hover_bg.darken(0.08)))
                                            .on_click(move |_, window, cx| {
                                                if let Some(page) = weak.upgrade() {
                                                    let gid = gid.clone();
                                                    page.update(cx, |page, cx| {
                                                        page.batch_move(gid, window, cx);
                                                    });
                                                }
                                                pop.update(cx, |s, cx| s.dismiss(window, cx));
                                            })
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .text_size(px(super::tokens::TS_SM))
                                                    .child(name),
                                            ),
                                    );
                                }
                                // 外层锚容器：不滚动，承载滚动条 overlay
                                v_flex()
                                    .relative()
                                    .vertical_scrollbar(&bm_scroll)
                                    .child(panel)
                                    .into_any_element()
                            }),
                    )
                    .child(
                        Button::new("batch-share")
                            .ghost()
                            .small()
                            .icon(IconName::Share2)
                            .tooltip(t("分享连接信息"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.batch_share(window, cx);
                            })),
                    )
                    .child(
                        Button::new("batch-config-export")
                            .ghost()
                            .small()
                            .label(t("导出连接配置"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                super::sapconfig_page::export_ids(this.selected_ids(), window, cx);
                            })),
                    )
                    .child(
                        Button::new("batch-delete")
                            .danger()
                            .ghost()
                            .small()
                            .icon(IconName::Trash)
                            // 删除是破坏性操作，加文字标签避免纯图标+tooltip 的误触风险（审计 P1）
                            .label(t("删除"))
                            .tooltip(t("批量删除"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.batch_delete(window, cx);
                            })),
                    )
                    // 分组分隔竖线 2：中间操作 | 取消选择
                    .child(div().w(px(1.)).h_5().bg(cx.theme().border))
                    .child(
                        Button::new("batch-clear")
                            .ghost()
                            .small()
                            .icon(IconName::X)
                            .tooltip(t("取消选择"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.clear_selection(cx);
                            })),
                    ),
            )
    }
}

impl MainPage {
    /// 全局快捷键
    /// - Ctrl+N 新增凭据 / Ctrl+F 聚焦搜索 / Ctrl+L 锁定 / Ctrl+K 快速登录
    /// - Enter 登录唯一选中项 / ArrowUp·Down 上下移动选中
    /// - 搜索框有内容时（is_searching）不拦截 Enter/Arrow，避免与输入冲突
    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let key: &str = event.keystroke.key.as_ref();
        let mods = &event.keystroke.modifiers;
        let simple = self.view_mode == ViewMode::Simple;
        if simple && self.handle_simple_key(event, window, cx) {
            return;
        }
        let is_searching = !self.search_query.is_empty();

        if mods.control && key == "n" {
            cx.stop_propagation();
            crate::ui::open_credential_panel(None, window, cx);
        } else if mods.control && key == "k" {
            cx.stop_propagation();
            cx.dispatch_action(&crate::ui::OpenQuickLogin);
        } else if !simple && mods.control && key == "f" {
            cx.stop_propagation();
            let input = self.search_input.clone();
            input.update(cx, |s, cx| s.focus(window, cx));
        } else if mods.control && key == "l" {
            cx.stop_propagation();
            cx.dispatch_action(&crate::ui::LockApp);
        } else if !simple
            && key == "enter"
            && !event.is_held
            && !is_searching
            && self.selected.len() == 1
        {
            cx.stop_propagation();
            let Some(id) = self.selected.iter().next().cloned() else {
                return;
            };
            self.login(id, window, cx);
        } else if !simple && key == "arrowdown" && !is_searching && !self.filtered.is_empty() {
            cx.stop_propagation();
            let cur = self.keyboard_selected_ix.unwrap_or(0);
            let next = (cur + 1).min(self.filtered.len() - 1);
            if next != cur {
                self.selected.clear();
                if let Some(id) = self.filtered_credential(next).map(|c| c.id.clone()) {
                    self.selected.insert(id);
                }
                self.keyboard_selected_ix = Some(next);
                cx.notify();
            }
        } else if !simple && key == "arrowup" && !is_searching && !self.filtered.is_empty() {
            cx.stop_propagation();
            let cur = self.keyboard_selected_ix.unwrap_or(0);
            let prev = cur.saturating_sub(1);
            if prev != cur {
                self.selected.clear();
                if let Some(id) = self.filtered_credential(prev).map(|c| c.id.clone()) {
                    self.selected.insert(id);
                }
                self.keyboard_selected_ix = Some(prev);
                cx.notify();
            }
        }
    }
}

impl Focusable for MainPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for MainPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // 视图切换和密度设置立即生效。后台持有存储锁时继续绘制已有快照。
        if let Ok(store) = AppState::global(cx).store.try_lock() {
            self.view_mode = store.settings.view_mode;
            self.compact_mode = store.settings.compact_mode;
        }
        if self.credentials.is_empty() && !self.has_archived_connections && self.load_error.is_none() {
            return self.render_first_run(cx);
        }
        if self.view_mode == ViewMode::Simple && self.load_error.is_none() {
            return self.render_simple(cx);
        }
        let count = self.filtered.len();
        let selected_count = self.selected.len();
        let is_searching = !self.search_query.is_empty();
        // 空态三分类：真空态（无任何凭据）显示教学文案；搜索/分组筛选空给恢复建议
        let empty_all = self.credentials.is_empty();
        let filter_active =
            is_searching || self.selected_group.is_some() || self.env_filter.is_some();
        let sidebar = window.viewport_size().width >= px(SIDEBAR_AT);
        let wide = window.viewport_size().width >= px(610.);
        let compact = self.compact_mode;
        // 卡片列表（uniform_list 虚拟滚动）
        let entity = cx.entity();
        let list = uniform_list(
            "cred-cards",
            self.filtered.len(),
            move |range, _window, cx| {
                let page = entity.read(cx);
                let weak = entity.clone().downgrade();
                range
                    .filter_map(|ix| {
                        let cred = page.filtered_credential(ix)?;
                        let is_selected = page.selected.contains(&cred.id);
                        let is_pinned = page.pinned.contains(&cred.id);
                        let just_copied = page.copied_id.as_deref() == Some(cred.id.as_str());
                        Some(
                            div()
                                .w_full()
                                .px_3()
                                .child(credential_card::render_card(
                                    cred,
                                    ix,
                                    is_selected,
                                    is_pinned,
                                    wide,
                                    compact,
                                    just_copied,
                                    !page.hidden_in_simple.contains(&cred.id),
                                    page.saving_list_change,
                                    page.logging_in_id.as_deref(),
                                    &weak,
                                    cx,
                                ))
                                .into_any_element(),
                        )
                    })
                    .collect()
            },
        )
        .track_scroll(&self.list_scroll)
        .w_full()
        .flex_1()
        .min_h_0();

        // 列表容器（搜索/批量栏下的卡片区域）；
        // relative 锚定滚动条 overlay（ScrollbarLayer 为 absolute inset_0 叠加层）
        let list_area = v_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .relative()
            .vertical_scrollbar(&self.list_scroll)
            .when(selected_count > 0, |this| this.pb(px(64.)))
            .when(selected_count == 0, |this| this.pb_3())
            .when(count > 0, |this| this.child(list))
            .when(count == 0, |this| {
                this.child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .child(
                            Icon::new(if empty_all {
                                IconName::KeyRound
                            } else {
                                IconName::Search
                            })
                            .size_8()
                            .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            div()
                                .text_center()
                                .text_size(px(super::tokens::TS_BASE))
                                .text_color(cx.theme().muted_foreground)
                                .child(if empty_all && self.has_archived_connections {
                                    t("所有连接均已归档，可在「分组管理」恢复。").to_string()
                                } else if empty_all {
                                    t("暂无凭据\n按 Ctrl+N 新增，或从 SAP 配置导入").to_string()
                                } else if is_searching {
                                    t("未找到匹配的凭据").to_string()
                                } else if self.selected_group.as_deref() == Some("recent") {
                                    tf("最近 {n} 天没有登录记录", &[&self.recent_days.to_string()])
                                } else if self.selected_group.as_deref() == Some("favorites") {
                                    t("还没有收藏的凭据\n在凭据卡片上点星标即可收藏").to_string()
                                } else if self.env_filter.is_some() {
                                    t("该环境下暂无凭据").to_string()
                                } else {
                                    t("该分组暂无凭据").to_string()
                                }),
                        )
                        // 筛选空（非真空态）才给恢复建议；真空态的教学文案已含指引
                        .when(filter_active && !empty_all, |this| {
                            this.child(
                                div()
                                    .text_center()
                                    .text_size(px(super::tokens::TS_SM))
                                    // 画布上的信息性文字走 text_secondary（muted 对灰底 3.8:1 不达 AA 小字）
                                    .text_color(super::tokens::text_secondary(cx))
                                    .child(t("试试更换搜索关键词，或切换分组筛选").to_string()),
                            )
                        }),
                )
            })
            .when(selected_count > 0, |this| {
                this.child(self.render_batch_bar(cx))
            });

        let toolbar = h_flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .pt_4()
            .pb_2()
            .child(div().flex_1().min_w_0().truncate()
                .font_weight(FontWeight::SEMIBOLD).text_size(px(tokens::TS_XL))
                .child(t("连接列表")))
            .when(filter_active && wide, |row| row.child(
                div().text_size(px(tokens::TS_BASE)).text_color(cx.theme().muted_foreground)
                    .child(tf("{shown} / {total} 条", &[&count.to_string(), &self.credentials.len().to_string()])),
            ))
            .child(Button::new("discover-connection").ghost()
                .icon(IconName::Monitor).tooltip(t("从本机获取"))
                .when(wide, |button| button.label(t("从本机获取")))
                .on_click(|_, window, cx| super::request_discovery(window, cx)))
            .child(Button::new("new-connection").primary().icon(IconName::Plus)
                .label(t("新增连接"))
                .on_click(|_, window, cx| super::open_credential_panel(None, window, cx)));

        let filter_row = h_flex()
            .flex_none()
            .gap_2()
            .px_4()
            .py_2()
            .child(div().flex_1().min_w_0().child(
                Input::new(&self.search_input)
                    .prefix(Icon::new(IconName::Search).size_4())
                    .text_size(px(tokens::TS_MD))
                    .bg(cx.theme().secondary)
                    .border_color(cx.theme().secondary)
                    .cleanable(true),
            ))
            .when(self.saving_list_change, |row| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(px(tokens::TS_XS))
                        .text_color(cx.theme().muted_foreground)
                        .child(t("正在保存…")),
                )
            })
            .child(self.render_sort_select(cx));

        let list_header = h_flex()
            .items_center()
            .gap_3()
            .flex_none()
            .mx_3()
            .mt_2()
            .px_4()
            .py_2()
            .bg(cx.theme().table_head)
            .rounded_t(cx.theme().radius)
            .border_b_1()
            .border_color(cx.theme().border)
            .text_size(px(tokens::TS_BASE))
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().table_head_foreground)
            .child(
                h_flex()
                    .w(px(credential_card::CHECK_WIDTH))
                    .flex_none()
                    .child(
                        gpui_kit::component::checkbox::Checkbox::new("worklist-check-all")
                            .accessibility_label(t("全选当前列表"))
                            .checked(count > 0 && selected_count == count)
                            .on_click(cx.listener(|this, _, _, cx| this.toggle_select_all(cx))),
                    ),
            )
            .child(div().flex_1().min_w_0().truncate().child(t("业务系统")))
            .child(
                div()
                    .w(px(credential_card::account_width(wide)))
                    .flex_none()
                    .truncate()
                    .child(t("账号 / 集团")),
            )
            .when(wide, |row| {
                row.child(
                    div()
                        .debug_selector(|| "environment-header".into())
                        .w(px(credential_card::ENV_WIDTH))
                        .flex_none()
                        .child(t("环境")),
                )
            })
            .child(
                div()
                    .w(px(credential_card::ACTIONS_WIDTH))
                    .flex_none()
                    .text_right()
                    .child(t("操作")),
            );

        // 列表标题固定在滚动区上方。
        let content = v_flex()
            .flex_1()
            .min_h_0()
            .min_w_0()
            // v5 Should #16：加载失败常驻错误条（此时列表保留的是上次成功的数据）
            .when_some(self.load_error.clone(), |this, err| {
                this.child(
                    div()
                        .id("main-load-error")
                        .px_3()
                        .py_2()
                        .text_size(px(super::tokens::TS_SM))
                        .text_color(cx.theme().danger)
                        .child(tf("加载失败：{e}（已保留上次成功加载的数据）", &[&err])),
                )
            })
            .child(
                v_flex()
                    .flex_none()
                    .bg(cx.theme().popover)
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(toolbar)
                    .child(filter_row)
                    .when(!sidebar, |controls| controls.child(
                        h_flex().px_4().pb_2().gap_2()
                            .child(self.render_group_select(true, cx))
                            .child(self.environment_menu(cx)),
                    )),
            )
            .when(count > 0, |content| content.child(list_header))
            .child(list_area);

        // 根：absolute().inset_0() 锚定到 mod.rs 的 relative wrapper——
        // Entity 边界处 flex_1/size_full 高度解析不可靠（卡片列表塌缩的
        // 根因），与 SapApp 根同一修法。
        h_flex()
            .id("main-page")
            .absolute()
            .inset_0()
            .items_stretch()
            .bg(super::tokens::page_bg(cx))
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key_down))
            .when(sidebar, |root| root.child(self.render_sidebar(window, cx)))
            .child(content)
            // 删除凭据确认弹窗（不可逆操作，二次确认；确认后走 delete_credential + undo 通知）
            .when_some(self.pending_delete_cred_id.clone(), |root, cred_id| {
                root.child(self.render_delete_confirm_dialog(cred_id, cx))
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{AppState, MainPage, MasterSecret, SortBy};
    use gpui_kit::component::Root;
    use gpui_kit::{AppContext as _, TestAppContext, TestDispatcher};
    use sap_backend::models::{Credential, Group};

    #[test]
    fn range_selection_respects_visible_order_and_clears_its_anchor_on_refresh() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            let mut store = AppState::global(cx).store.lock();
            store.settings.default_group.clear();
            store.settings.hidden_in_simple.clear();
            store.settings.pinned_credential_ids = vec!["bb".into()];
            store.groups = vec![Group {
                id: "project".into(),
                group_name: "Project".into(),
                entries: vec!["bb".into()],
                is_system: false,
                is_default: false,
                archived: false,
                created_at: chrono::Utc::now(),
                updated_at: chrono::Utc::now(),
            }];
            store.credentials = ["cc", "bb", "aa", "dd"]
                .into_iter()
                .map(|id| Credential {
                    id: id.into(),
                    connection_id: id.into(),
                    environment: if id == "dd" { "production" } else { "test" }.into(),
                    group_id: (id == "bb").then(|| "project".into()),
                    is_favorite: id == "bb",
                    ..Default::default()
                })
                .collect();
        });
        let (_, cx) = cx.add_window_view(|window, cx| {
            let page = cx.new(|cx| MainPage::new(MasterSecret::new("fixture".into()), window, cx));
            page.update(cx, |page, cx| {
                page.sort_by = SortBy::Name;
                page.apply_search("env:测试", cx);
                assert_eq!(page.filtered.len(), 3);
                page.select_single("cc", 2, cx);
                page.select_range("bb", 0, cx);
                assert_eq!(page.selected_ids(), ["bb", "aa", "cc"]);

                page.apply_search("env:测试", cx);
                page.select_range("aa", 1, cx);
                assert_eq!(page.selected_ids(), ["aa"]);

                page.drill_to_group("project".into(), cx);
                AppState::global(cx).store.lock().groups[0].archived = true;
                page.refresh(cx);
                assert_eq!(page.selected_group, None);
                assert!(page.has_archived_connections);
                assert!(page.filtered.iter().all(|&ix| page.credentials[ix].id != "bb"));
                assert!(page.simple_visible.iter().all(|&ix| page.credentials[ix].id != "bb"));

                AppState::global(cx).store.lock().groups[0].archived = false;
                page.refresh(cx);
                assert!(!page.has_archived_connections);
                assert!(page.filtered_credential(0).is_some_and(|cred| cred.id == "bb" && cred.is_favorite));
            });
            Root::new(page, window, cx)
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

fn launch_connection(
    store: &sap_backend::Store,
    master: &MasterSecret,
    id: String,
) -> sap_backend::commands::CmdResult<()> {
    if crate::preview_mode() {
        // The debug preview always uses a local stand-in and never starts an external process.
        std::thread::sleep(std::time::Duration::from_millis(250));
        return Err(sap_backend::commands::CommandError::External(
            t("模拟启动失败。预览没有启动 SAP GUI。").into(),
        ));
    }
    sap_cmd::login_to_sap(store, master, id)
}

fn render_simple_row(
    cred: &Credential,
    selected: bool,
    busy: bool,
    launching: bool,
    weak: &WeakEntity<MainPage>,
    cx: &App,
) -> AnyElement {
    use gpui_kit::component::menu::ContextMenuExt as _;
    let id = cred.id.clone();
    let name = cred
        .display_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| cred.connection_id.clone());
    let env = credential_card::env_label(&cred.environment).unwrap_or_else(|| t("未分类"));
    let account = if cred.username.is_empty() {
        t("待补全").into()
    } else {
        cred.username.clone()
    };
    let detail = format!(
        "{}  ·  {} {}  ·  {}",
        account,
        t("集团"),
        if cred.client.is_empty() {
            "—"
        } else {
            &cred.client
        },
        language_label(&cred.language)
    );
    let needs_info = credential_card::login_disabled_hint(cred).is_some();
    let (env_bg, env_fg) = tokens::env_soft_colors(&cred.environment, cx);
    let secondary = cx.theme().secondary;
    let foreground = tokens::text_secondary(cx);
    h_flex()
        .id(ElementId::Name(SharedString::from(format!(
            "simple-row-{id}"
        ))))
        .debug_selector(|| "simple-connection-row".into())
        .w_full()
        .h(px(74.))
        .px_4()
        .gap_3()
        .border_1()
        .rounded(px(11.))
        .border_color(if selected {
            cx.theme().list_active_border
        } else {
            cx.theme().border
        })
        .when(selected, |row| row.bg(cx.theme().list_active))
        .hover(move |row| row.bg(secondary.opacity(0.46)))
        .on_click({
            let weak = weak.clone();
            let id = id.clone();
            move |event, window, cx| {
                if let Some(page) = weak.upgrade() {
                    page.update(cx, |page, cx| {
                        page.focus_handle.focus(window, cx);
                        page.simple_selection = Some(id.clone());
                        cx.notify();
                        if event.click_count() == 2 {
                            page.open_or_login(id.clone(), window, cx);
                        }
                    });
                }
            }
        })
        .context_menu({
            let weak = weak.clone();
            let id = id.clone();
            move |menu, _, _| {
                let weak = weak.clone();
                let export = credential_card::config_export_item(id.clone());
                let id = id.clone();
                menu.item(
                    PopupMenuItem::new(t("编辑登录信息")).on_click(move |_, window, cx| {
                        if let Some(page) = weak.upgrade() {
                            page.update(cx, |page, cx| page.open_edit(id.clone(), window, cx));
                        }
                    }),
                ).item(export)
            }
        })
        .child(
            h_flex()
                .size_10()
                .flex_none()
                .justify_center()
                .rounded(px(10.))
                .bg(env_bg)
                .child(credential_card::system_avatar(cred, &name, px(20.), env_fg)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .min_w_0()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(15.))
                                .child(name),
                        )
                        .child(
                            div()
                                .flex_none()
                                .rounded(px(4.))
                                .px_1()
                                .bg(env_bg)
                                .text_color(env_fg)
                                .text_size(px(11.))
                                .child(env),
                        ),
                )
                .child(
                    div()
                        .truncate()
                        .text_color(foreground)
                        .text_size(px(12.))
                        .child(detail),
                ),
        )
        .child(
            Button::new(SharedString::from(format!("simple-login-{id}")))
                .small()
                .when(selected && !needs_info, |button| button.primary())
                .when(!selected || needs_info, |button| button.outline())
                .when(needs_info, |button| button.text_color(cx.theme().warning))
                .icon(IconName::ArrowRight)
                .disabled(busy)
                .label(if launching {
                    t("正在启动…")
                } else if needs_info {
                    t("补全")
                } else {
                    t("登录")
                })
                .on_click({
                    let weak = weak.clone();
                    move |_, window, cx| {
                        cx.stop_propagation();
                        if let Some(page) = weak.upgrade() {
                            page.update(cx, |page, cx| page.open_or_login(id.clone(), window, cx));
                        }
                    }
                }),
        )
        .into_any_element()
}

impl MainPage {
    /// 删除凭据确认弹窗（从 render 提取：render 仅保留 when_some 挂载点）
    fn render_delete_confirm_dialog(&self, cred_id: String, cx: &mut Context<Self>) -> AnyElement {
        let display_name = self
            .credentials
            .iter()
            .find(|c| c.id == cred_id)
            .map(|c| {
                c.display_name
                    .clone()
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| c.connection_id.clone())
            })
            .unwrap_or_default();
        let cred_id_del = cred_id;
        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(gpui::black().opacity(0.35))
            .child(
                v_flex()
                    .w(px(400.))
                    .rounded(px(8.))
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(cx.theme().border)
                    .shadow_lg()
                    .overflow_hidden()
                    .child(
                        h_flex()
                            .gap_3()
                            .p_4()
                            .items_center()
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size_5()
                                    .text_color(cx.theme().danger),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(
                                        div()
                                            .text_base()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(cx.theme().foreground)
                                            .child(t("删除凭据")),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(tf(
                                                "确定要删除「{name}」吗？\n关联的脚本和登录记录也将被清除。",
                                                &[&display_name],
                                            )),
                                    ),
                            ),
                    )
                    .child(div().h(px(1.)).bg(cx.theme().border))
                    .child(
                        h_flex()
                            .gap(px(8.))
                            .p_4()
                            .justify_end()
                            .child(
                                Button::new("mp-del-cancel")
                                    .small()
                                    .ghost()
                                    .label(t("取消"))
                                    .on_click(cx.listener(|this, _, _w, _cx| {
                                        this.pending_delete_cred_id = None;
                                    })),
                            )
                            .child(
                                Button::new("mp-del-confirm")
                                    .small()
                                    .danger()
                                    .label(t("删除"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        let id = cred_id_del.clone();
                                        this.delete_credential(id, window, cx);
                                        this.pending_delete_cred_id = None;
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}
