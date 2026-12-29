//! 凭证新增/编辑表单（右侧面板 + 三页签：连接 / 凭据 / SNC）
//!
//! 对应 Tauri 版 CredentialModal.tsx：
//! - 必填校验与页签跳转逻辑一致
//! - 编辑时密码留空表示不修改
//! - 分组选择仅列自定义分组（系统分组由环境自动归类）
//!
//! 布局：根节点 absolute().inset_0() 锚定面板容器（绕过 Entity 边界高度链断裂），
//! 页签/页脚固定、内容卡片内部滚动 → 小窗口下底栏按钮不会被挤出可视区。

use super::credential_card::custom_icon_character;
use super::i18n::{t, tf};
use super::MasterSecret;
use gpui_kit::assets::IconName;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    button::{Button, ButtonCustomVariant, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use sap_backend::commands::credentials as cred_cmd;
use sap_backend::models::{Credential, Group};

use crate::state::AppState;

use super::main_page::MainPage;
use zeroize::Zeroizing;

/// 页签（id，显示名运行时经 i18n 翻译）
const TABS: [&str; 3] = ["cred", "conn", "snc"];

/// 语言选项（仅中英日）代码
/// 凭据表单与批量设置弹层共用（main_page.rs 引用）
pub(crate) const LANG_CODES: [&str; 3] = ["ZH", "EN", "JA"];

/// 环境选项代码
/// 凭据表单与批量设置弹层共用（main_page.rs 引用）
pub(crate) const ENV_CODES: [&str; 5] = ["production", "test", "development", "configuration", ""];

/// SNC QOP 选项值
const SNC_QOP_VALUES: [&str; 5] = ["1", "2", "3", "8", "9"];

fn tab_label(id: &str) -> &'static str {
    match id {
        "conn" => t("高级设置"),
        "cred" => t("登录账号"),
        _ => "SNC",
    }
}

/// 语言显示名（表单与批量设置弹层共用）
pub(crate) fn language_label(code: &str) -> &'static str {
    match code {
        "ZH" => t("中文"),
        "EN" => t("英文"),
        _ => t("日文"),
    }
}

/// 环境显示名（表单与批量设置弹层共用）
pub(crate) fn environment_label(code: &str) -> &'static str {
    match code {
        "production" => t("生产环境"),
        "test" => t("测试环境"),
        "development" => t("开发环境"),
        "configuration" => t("配置环境"),
        _ => t("未分类"),
    }
}

/// SNC QOP 显示名
fn snc_qop_label(v: &str) -> &'static str {
    match v {
        "1" => t("认证"),
        "2" => t("完整性"),
        "3" => t("隐私"),
        "8" => t("最大"),
        _ => t("默认"),
    }
}

/// 创建输入框状态（带初始值与占位符）
fn new_input(window: &mut Window, cx: &mut App, v: &str, ph: &str) -> Entity<InputState> {
    let state = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
    if !v.is_empty() {
        state.update(cx, |s, cx| s.set_value(v.to_string(), window, cx));
    }
    state
}

#[derive(Clone, Copy)]
enum SecretAction {
    Current,
    History(usize),
    Generate { length: usize, symbols: bool },
}

pub struct CredentialForm {
    editing_id: Option<String>,
    service_uuid: String,
    landscape_draft: bool,
    saved_login: Option<Credential>,
    showing_saved: bool,
    secret_busy: bool,
    history_open: bool,
    visible_history: Option<(usize, Zeroizing<String>)>,
    generated: bool,
    generator_length: Entity<InputState>,
    generator_symbols: bool,
    saving: bool,
    /// 主密码（面板销毁时内存清零）
    /// 受保护的主密码副本（析构自动清零）
    master_password: MasterSecret,
    weak_main: WeakEntity<MainPage>,

    active_tab: &'static str,
    sap_gui_path: Option<String>,
    detected_gui_path: Option<String>,
    /// 字段级校验错误（2026-09-29 审计④：内联红字替代纯 toast），key = 字段标识
    field_errors: std::collections::HashMap<&'static str, String>,
    /// 脏标记（2026-09-29 审计 P0-2）：任何输入/选择改动置位，取消/Esc 时用于确认
    dirty: bool,
    /// 输入框 Change 订阅（首次 render 时挂载——new() 阶段字段尚未构造完成）
    subscriptions_done: bool,
    /// 焦点句柄（根容器 track_focus，供 Esc / Ctrl+Enter 键处理）
    focus_handle: gpui::FocusHandle,
    connection_type: String,
    environment: String,
    color_tag: String,
    group_id: Option<String>,
    snc_enabled: bool,
    snc_sso: bool,
    snc_qop: String,
    language: String,
    /// 编辑时保留收藏状态（后端 update 不回写该字段）
    is_favorite: bool,
    /// 自定义分组（footer 选择用）
    custom_groups: Vec<Group>,

    // 文本输入
    display_name: Entity<InputState>,
    icon_character: Entity<InputState>,
    system_id: Entity<InputState>,
    connection_id: Entity<InputState>,
    client: Entity<InputState>,
    username: Entity<InputState>,
    password: Entity<InputState>,
    app_server: Entity<InputState>,
    system_number: Entity<InputState>,
    message_server: Entity<InputState>,
    message_server_port: String,
    logon_group: Entity<InputState>,
    saprouter: Entity<InputState>,
    description: Entity<InputState>,
    snc_name: Entity<InputState>,
    /// 登录后动作类型: "" = 无 | "transaction" | "report" | "command"
    post_login_action_type: String,
    post_login_action: Entity<InputState>,
    /// 内容滚动 handle（内容卡片滚动条 overlay 读取位置用）
    content_scroll: ScrollHandle,
}

/// 销毁时把主密码内存清零
impl Drop for CredentialForm {
    fn drop(&mut self) {
        use zeroize::Zeroize as _;
        self.master_password.zeroize();
    }
}

impl CredentialForm {
    pub fn new(
        editing: Option<Credential>,
        master_password: MasterSecret,
        weak_main: WeakEntity<MainPage>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let store = AppState::global(cx).store.clone();
        let custom_groups = {
            let s = store.lock();
            s.groups
                .iter()
                .filter(|g| !g.is_system && !g.is_default)
                .cloned()
                .collect::<Vec<_>>()
        };

        let e = editing.unwrap_or_default();
        let is_edit = !e.id.is_empty();
        let editing_id = if is_edit { Some(e.id.clone()) } else { None };

        Self {
            editing_id,
            service_uuid: e.uuid.clone(),
            landscape_draft: false,
            showing_saved: false,
            secret_busy: false,
            history_open: false,
            visible_history: None,
            generated: false,
            generator_length: new_input(window, cx, "16", ""),
            generator_symbols: true,
            saving: false,
            master_password,
            weak_main,
            active_tab: "cred",
            sap_gui_path: e.sap_gui_path.clone(),
            detected_gui_path: sap_backend::sap_automation::detected_gui_launcher(),
            field_errors: std::collections::HashMap::new(),
            dirty: false,
            subscriptions_done: false,
            focus_handle: cx.focus_handle(),
            connection_type: if e.connection_type.is_empty() {
                "direct".to_string()
            } else {
                e.connection_type.clone()
            },
            environment: e.environment.clone(),
            color_tag: e.color_tag.clone(),
            group_id: sap_backend::storage::business_group(&custom_groups, e.group_id.as_deref())
                .map(|group| group.id.clone()),
            snc_enabled: e.snc_enabled,
            snc_sso: e.snc_sso,
            snc_qop: if e.snc_qop.is_empty() {
                "9".to_string()
            } else {
                e.snc_qop.clone()
            },
            language: if e.language.is_empty() {
                "ZH".to_string()
            } else {
                e.language.clone()
            },
            is_favorite: e.is_favorite,
            custom_groups,
            display_name: new_input(
                window,
                cx,
                &e.display_name.clone().unwrap_or_default(),
                t("自定义别名（可选）"),
            ),
            icon_character: new_input(
                window,
                cx,
                e.icon_character.as_deref().unwrap_or_default(),
                t("留空使用名称首字"),
            ),
            system_id: new_input(window, cx, &e.system_id, t("如 PRD")),
            connection_id: new_input(window, cx, &e.connection_id, t("如 SAP-PRD-100")),
            client: new_input(window, cx, &e.client, t("如 100")),
            username: new_input(window, cx, &e.username, t("SAP 用户名")),
            password: {
                let ph = if !e.encrypted_password.is_empty() {
                    t("留空保持不变")
                } else {
                    t("密码")
                };
                cx.new(|cx| InputState::new(window, cx).masked(true).placeholder(ph))
            },
            app_server: new_input(window, cx, &e.app_server, t("应用服务器地址")),
            system_number: new_input(window, cx, &e.system_number, t("如 00")),
            message_server: new_input(window, cx, &e.message_server, t("消息服务器地址")),
            message_server_port: e.message_server_port.clone(),
            logon_group: new_input(window, cx, &e.logon_group, t("登录组")),
            saprouter: new_input(window, cx, &e.saprouter, t("如 /H/1.2.3.4/H/")),
            description: new_input(window, cx, &e.description, t("备注描述")),
            snc_name: new_input(window, cx, &e.snc_name, t("如 p:CN=ERP, O=Company, C=DE")),
            post_login_action_type: e.post_login_action_type.clone().unwrap_or_default(),
            post_login_action: new_input(
                window,
                cx,
                &e.post_login_action.clone().unwrap_or_default(),
                t("如 SE38"),
            ),
            content_scroll: ScrollHandle::new(),
            saved_login: is_edit.then_some(e),
        }
    }

    fn val(&self, s: &Entity<InputState>, cx: &App) -> String {
        s.read(cx).value().trim().to_string()
    }

    fn login_account(&self, cx: &App) -> Credential {
        Credential {
            id: self.editing_id.clone().unwrap_or_default(),
            system_id: self.val(&self.system_id, cx),
            client: self.val(&self.client, cx),
            username: self.val(&self.username, cx),
            ..Default::default()
        }
    }

    fn saved_login_for_form(
        &self,
        cx: &App,
    ) -> (&str, Option<&sap_backend::models::PasswordRotation>) {
        self.saved_login.as_ref().map_or(("", None), |saved| {
            saved.login_secrets_for(
                &self.val(&self.system_id, cx),
                &self.val(&self.client, cx),
                &self.val(&self.username, cx),
            )
        })
    }

    fn hide_login_secrets(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.visible_history = None;
        self.password.update(cx, |input, cx| {
            input.set_masked(true, window, cx);
            if self.showing_saved {
                input.set_value("", window, cx);
            }
        });
        self.showing_saved = false;
    }

    fn toggle_login_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.secret_busy {
            return;
        }
        let input = self.password.read(cx);
        if !input.presentation().is_masked() {
            self.hide_login_secrets(window, cx);
        } else if !input.value().is_empty() {
            self.password
                .update(cx, |input, cx| input.set_masked(false, window, cx));
        } else if !self.saved_login_for_form(cx).0.is_empty() {
            self.run_secret_action(SecretAction::Current, window, cx);
        }
        cx.notify();
    }

    fn generate_secret(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Ok(length @ 8..=40) = self.val(&self.generator_length, cx).parse::<usize>() else {
            super::show_operation_error(
                window,
                cx,
                t("无法生成密码"),
                t("密码长度必须介于 8 到 40 位。").into(),
                t("请修改长度后重试。"),
            );
            return;
        };
        self.run_secret_action(
            SecretAction::Generate {
                length,
                symbols: self.generator_symbols,
            },
            window,
            cx,
        );
    }

    fn run_secret_action(
        &mut self,
        action: SecretAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.secret_busy || self.saving {
            return;
        }
        self.secret_busy = true;
        let store = AppState::global(cx).store.clone();
        let master = self.master_password.clone();
        let account = self.login_account(cx);
        let requested_account = account.clone();
        cx.notify();
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    match action {
                        SecretAction::Current => {
                            cred_cmd::reveal_login_secret(&store, &master, &account, None)
                        }
                        SecretAction::History(index) => {
                            cred_cmd::reveal_login_secret(&store, &master, &account, Some(index))
                        }
                        SecretAction::Generate { length, symbols } => {
                            cred_cmd::generate_login_secret(
                                &store, &master, &account, length, symbols,
                            )
                        }
                    }
                })
                .await;
            let _ = this.update_in(window, |form, window, cx| {
                form.secret_busy = false;
                let account = form.login_account(cx);
                cx.notify();
                if form.active_tab != "cred"
                    || !account.matches_login_account(
                        &requested_account.system_id,
                        &requested_account.client,
                        &requested_account.username,
                    )
                {
                    return;
                }
                match result {
                    Ok(value) if !value.is_empty() => match action {
                        SecretAction::History(index) if form.history_open => {
                            form.visible_history = Some((index, value))
                        }
                        SecretAction::History(_) => {}
                        SecretAction::Current | SecretAction::Generate { .. } => {
                            form.visible_history = None;
                            form.showing_saved = matches!(action, SecretAction::Current);
                            if !form.showing_saved {
                                form.generated = true;
                                form.dirty = true;
                                form.field_errors.remove("password");
                            }
                            form.password.update(cx, |input, cx| {
                                input.set_value(value.as_str(), window, cx);
                                input.set_masked(false, window, cx);
                                if matches!(action, SecretAction::Generate { .. }) {
                                    input.focus(window, cx);
                                    input.select_all(window, cx);
                                }
                            });
                        }
                    },
                    Ok(_) => {}
                    Err(error) => super::show_operation_error(
                        window,
                        cx,
                        if matches!(action, SecretAction::Generate { .. }) {
                            t("无法生成密码")
                        } else {
                            t("无法查看密码")
                        },
                        error.to_string(),
                        t("请重新打开编辑连接后重试。"),
                    ),
                }
            });
        })
        .detach();
    }

    pub(super) fn mark_landscape_draft(&mut self) {
        self.landscape_draft = true;
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.dirty
    }

    pub(super) fn is_saving(&self) -> bool {
        self.saving
    }

    pub(super) fn confirm_discard(
        window: &mut Window,
        cx: &mut App,
        on_discard: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        Self::confirm_discard_with_message(
            window,
            cx,
            t("放弃修改？"),
            t("有未保存的修改。离开后，本次输入将丢失。"),
            t("放弃修改"),
            |_, _| {},
            on_discard,
        );
    }

    pub(super) fn confirm_discard_with_message(
        window: &mut Window,
        cx: &mut App,
        title: &'static str,
        message: &'static str,
        discard_label: &'static str,
        on_keep: impl Fn(&mut Window, &mut App) + 'static,
        on_discard: impl Fn(&mut Window, &mut App) + 'static,
    ) {
        let on_keep = std::rc::Rc::new(on_keep);
        let on_discard = std::rc::Rc::new(on_discard);
        window.open_dialog(cx, move |dialog, _, _| {
            let on_close = on_keep.clone();
            let on_keep = on_keep.clone();
            let on_discard = on_discard.clone();
            dialog
                .title(title)
                .min_w(px(340.))
                .on_ok(|_, _, _| false)
                .on_close(move |_, window, cx| on_close(window, cx))
                .content(move |content, _, _| {
                    let on_keep = on_keep.clone();
                    let on_discard = on_discard.clone();
                    content.child(
                        v_flex()
                            .gap_3()
                            .pb_2()
                            .child(div().child(message))
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("discard-keep")
                                            .label(t("继续编辑"))
                                            .on_click(move |_, window, cx| {
                                                window.close_dialog(cx);
                                                on_keep(window, cx);
                                            }),
                                    )
                                    .child(
                                        Button::new("discard-confirm")
                                            .danger()
                                            .label(discard_label)
                                            .on_click(move |_, window, cx| {
                                                window.close_dialog(cx);
                                                on_discard(window, cx);
                                            }),
                                    ),
                            ),
                    )
                })
        });
    }

    pub(super) fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || window.has_active_dialog(cx) {
            return;
        }
        if self.is_dirty() {
            let form = cx.entity().downgrade();
            Self::confirm_discard(window, cx, move |_, cx| {
                if let Some(form) = form.upgrade() {
                    form.update(cx, |form, cx| form.close_panel_now(cx));
                }
            });
        } else {
            self.close_panel_now(cx);
        }
    }

    /// 关闭面板回主界面（放弃修改确认 / 无修改时的直接关闭）
    fn close_panel_now(&mut self, cx: &mut Context<Self>) {
        if let Some(app) = AppState::global(cx)
            .weak_app
            .clone()
            .and_then(|w| w.upgrade())
        {
            app.update(cx, |app, cx| app.close_panel_impl(cx));
        }
    }

    /// 收集表单为 Credential
    fn collect(&self, cx: &App) -> Credential {
        Credential {
            config_id: None,
            id: self.editing_id.clone().unwrap_or_default(),
            connection_id: self.val(&self.connection_id, cx),
            client: self.val(&self.client, cx),
            username: self.val(&self.username, cx),
            password: if self.showing_saved {
                String::new()
            } else {
                self.password.read(cx).value().to_string()
            },
            encrypted_password: String::new(),
            rotation: None,
            other_logins: Vec::new(),
            language: self.language.clone(),
            connection_type: self.connection_type.clone(),
            system_id: self.val(&self.system_id, cx),
            app_server: self.val(&self.app_server, cx),
            system_number: self.val(&self.system_number, cx),
            message_server: self.val(&self.message_server, cx),
            message_server_port: self.message_server_port.clone(),
            logon_group: self.val(&self.logon_group, cx),
            saprouter: self.val(&self.saprouter, cx),
            description: self.val(&self.description, cx),
            post_login_action: if self.post_login_action_type.is_empty() {
                None
            } else {
                let v = self.val(&self.post_login_action, cx);
                (!v.is_empty()).then_some(v)
            },
            post_login_action_type: if self.post_login_action_type.is_empty() {
                None
            } else {
                Some(self.post_login_action_type.clone())
            },
            script_path: None,
            group_id: self.group_id.clone(),
            script_storage_group: None,
            environment: self.environment.clone(),
            login_count: 0,
            last_login_at: None,
            color_tag: self.color_tag.clone(),
            is_favorite: self.is_favorite,
            favorite_order: None,
            // 空串按未填写处理，避免存出 Some("") 干扰显示逻辑
            display_name: {
                let v = self.val(&self.display_name, cx);
                Some(v).filter(|v| !v.is_empty())
            },
            icon_character: {
                let value = self.val(&self.icon_character, cx);
                (!value.is_empty()).then_some(value)
            },
            sap_gui_path: self.sap_gui_path.clone(),
            uuid: self.service_uuid.clone(),
            snc_enabled: self.snc_enabled,
            snc_name: self.val(&self.snc_name, cx),
            snc_qop: self.snc_qop.clone(),
            snc_sso: self.snc_sso,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    fn save(&mut self, login_after_save: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving || self.secret_busy || window.has_active_dialog(cx) {
            return;
        }
        let mut form = self.collect(cx);
        if form.connection_id.is_empty() {
            form.connection_id = form.system_id.clone();
        }
        let mut errors = Vec::new();
        if form
            .icon_character
            .as_deref()
            .is_some_and(|value| custom_icon_character(value).is_none())
        {
            errors.push((
                "icon_character",
                "cred",
                t("图标字符只能填写一个，例如「测」或 Q。"),
            ));
        }
        if !valid_client(&form.client) {
            errors.push(("client", "cred", t("集团必须是三位数字，例如 030。")));
        }
        if login_after_save && form.username.is_empty() {
            errors.push(("username", "cred", t("用户名必填")));
        } else if form.snc_enabled && form.username.is_empty() {
            errors.push(("username", "cred", t("SNC 账户必填")));
        }
        if login_after_save
            && !(form.snc_enabled && form.snc_sso)
            && self.saved_login_for_form(cx).0.is_empty()
            && form.password.is_empty()
        {
            errors.push(("password", "cred", t("请填写 SAP 登录密码。")));
        }
        if form.language.is_empty() {
            errors.push(("language", "cred", t("语言必填")));
        }
        if form.system_id.is_empty() {
            errors.push(("system_id", "conn", t("系统标识必填")));
        }
        if form.connection_type == "direct" {
            if form.app_server.is_empty() {
                errors.push(("app_server", "conn", t("应用服务器必填")));
            }
            if form.system_number.is_empty() {
                errors.push(("system_number", "conn", t("实例编号必填")));
            }
        } else {
            if form.message_server.is_empty() {
                errors.push(("message_server", "conn", t("消息服务器必填")));
            }
            if form.logon_group.is_empty() {
                errors.push(("logon_group", "conn", t("登录组必填")));
            }
        }
        if form.snc_enabled && form.snc_name.is_empty() {
            errors.push(("snc_name", "snc", t("SNC 名称必填")));
        }

        self.field_errors = errors
            .iter()
            .map(|(field, _, message)| (*field, (*message).to_string()))
            .collect();
        if let Some(&(field, tab, _)) = errors.first() {
            self.active_tab = tab;
            self.content_scroll.set_offset(point(px(0.), px(0.)));
            let field = match field {
                "icon_character" => Some(&self.icon_character),
                "client" => Some(&self.client),
                "username" => Some(&self.username),
                "password" => Some(&self.password),
                "system_id" => Some(&self.system_id),
                "app_server" => Some(&self.app_server),
                "system_number" => Some(&self.system_number),
                "message_server" => Some(&self.message_server),
                "logon_group" => Some(&self.logon_group),
                "snc_name" => Some(&self.snc_name),
                _ => None,
            }
            .cloned();
            let message = errors
                .iter()
                .map(|(_, _, message)| *message)
                .collect::<Vec<_>>()
                .join("\n");
            let next_step = if self.field_errors.contains_key("icon_character") {
                t("请修正标记的字段后重试。")
            } else {
                t("请补齐标记的字段后重试。")
            };
            // 焦点先交给已挂载的错误字段，关闭弹窗后焦点回到该输入框。
            window.on_next_frame(move |window, cx| {
                if let Some(input) = field {
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
                super::show_operation_error(window, cx, t("无法保存连接"), message, next_step);
            });
            cx.notify();
            return;
        }

        self.hide_login_secrets(window, cx);
        self.saving = true;
        self.focus_handle.focus(window, cx);
        cx.notify();
        let store = AppState::global(cx).store.clone();
        let mp = self.master_password.clone();
        let is_edit = self.editing_id.is_some();
        let landscape_draft = self.landscape_draft;
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    if is_edit {
                        cred_cmd::update_credential(&store, &mp, form)
                    } else if landscape_draft {
                        cred_cmd::add_landscape_credential(&store, &mp, form)
                    } else {
                        cred_cmd::add_credential(&store, &mp, form)
                    }
                    .map(|saved| saved.id)
                })
                .await;

            let _ = this.update_in(window, |form, window, cx| {
                form.saving = false;
                match result {
                    Ok(id) => {
                        form.dirty = false;
                        form.close_panel_now(cx);
                        window.push_notification(t("凭据已保存"), cx);
                        if let Some(page) = form.weak_main.upgrade() {
                            page.update(cx, |page, cx| {
                                page.refresh(cx);
                                if login_after_save {
                                    page.login(id, window, cx);
                                }
                            });
                        }
                    }
                    Err(error) => super::show_operation_error(
                        window,
                        cx,
                        t("无法保存连接"),
                        error.to_string(),
                        t("请检查填写内容和本地存储权限后重试。"),
                    ),
                }
                cx.notify();
            });
        })
        .detach();
    }

    // === 渲染辅助 ===

    /// 字段行：label + 必填星号 + 输入框（+ 字段级内联错误红字，紧贴出错字段）
    fn render_field(
        label: &str,
        required: bool,
        input: impl IntoElement,
        error: Option<&str>,
        cx: &App,
    ) -> AnyElement {
        v_flex()
            .gap_1()
            .child(
                h_flex()
                    .gap(px(2.))
                    .text_size(px(super::tokens::TS_SM))
                    .text_color(super::tokens::text_secondary(cx))
                    .child(label.to_string())
                    .when(required, |this| {
                        this.child(div().text_color(cx.theme().danger).child("*"))
                    }),
            )
            .child(input)
            // 内联错误（2026-09-29 审计④）：错误就在出错字段下方，不用去 toast 里找
            .when_some(error, |this, e| {
                this.child(
                    div()
                        .text_size(px(super::tokens::TS_XS))
                        .text_color(cx.theme().danger)
                        .child(e.to_string()),
                )
            })
            .into_any_element()
    }

    /// 固定的操作页签，独立于下方内容滚动区域。
    fn render_tabs(weak: &WeakEntity<Self>, active_tab: &str, cx: &Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let (accent, hover) = if theme.mode.is_dark() {
            (theme.ring, rgb(0x263449).into())
        } else {
            (theme.primary, rgb(0xF1F5F9).into())
        };
        h_flex()
            .flex_none()
            .gap_1()
            .border_b_1()
            .border_color(theme.border)
            .children(TABS.into_iter().map(|id| {
                let weak = weak.clone();
                let selected = active_tab == id;
                v_flex()
                    .flex_none()
                    .gap_1()
                    .child(
                        Button::new(format!("form-tab-{id}"))
                            .min_w(px(60.))
                            .px_3()
                            .rounded(px(4.))
                            .custom(
                                ButtonCustomVariant::new(cx)
                                    .foreground(if selected { accent } else { theme.foreground })
                                    .hover(hover)
                                    .active(theme.list_active),
                            )
                            .when(selected, |button| button.font_weight(FontWeight::SEMIBOLD))
                            .label(tab_label(id))
                            .on_click(move |_, window, cx| {
                                if let Some(form) = weak.upgrade() {
                                    form.update(cx, |form, cx| {
                                        if form.active_tab == "cred" && id != "cred" {
                                            form.hide_login_secrets(window, cx);
                                            form.history_open = false;
                                        }
                                        form.active_tab = id;
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    // 选中标记单独绘制，悬停或按下时依然可见。
                    .child(
                        div()
                            .h(px(3.))
                            .w_full()
                            .rounded_t(px(2.))
                            .when(selected, |line| line.bg(accent)),
                    )
            }))
            .into_any_element()
    }

    /// 单选 chips 行（label + 值列表）
    fn render_choice_row(
        weak: &WeakEntity<Self>,
        label: &str,
        options: Vec<(String, String, bool)>,
        cx: &Context<Self>,
        on_pick: impl Fn(&mut Self, String) + Clone + 'static,
    ) -> AnyElement {
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_size(px(super::tokens::TS_SM))
                    .text_color(super::tokens::text_secondary(cx))
                    .child(label.to_string()),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(options.into_iter().map(move |(value, text, active)| {
                        let on_pick = on_pick.clone();
                        let weak = weak.clone();
                        div()
                            .id(format!("choice-{value}"))
                            .flex_none()
                            .px(px(10.))
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .cursor_pointer()
                            .text_size(px(super::tokens::TS_SM))
                            .map(|this| {
                                if active {
                                    this.bg(cx.theme().primary)
                                        .text_color(cx.theme().primary_foreground)
                                } else {
                                    this.bg(cx.theme().secondary)
                                        .text_color(cx.theme().foreground)
                                }
                            })
                            .child(text)
                            .on_click(move |_, _, cx| {
                                if let Some(form) = weak.upgrade() {
                                    form.update(cx, |form, cx| {
                                        on_pick(form, value.clone());
                                        cx.notify();
                                    });
                                }
                            })
                    })),
            )
            .into_any_element()
    }

    /// 登录语言下拉行（仅中英日）
    fn render_lang_row(&self, weak: WeakEntity<Self>, cx: &Context<Self>) -> AnyElement {
        let current_label = LANG_CODES
            .iter()
            .find(|v| **v == self.language)
            .map(|v| format!("{} ({v})", language_label(v)))
            .unwrap_or_else(|| format!("{} (ZH)", t("中文")));
        let language = self.language.clone();

        v_flex()
            .gap_1()
            .child(
                div()
                    .text_size(px(super::tokens::TS_SM))
                    .text_color(super::tokens::text_secondary(cx))
                    .child(t("登录语言")),
            )
            .child(
                Button::new("lang-select")
                    .secondary()
                    .small()
                    .w_full()
                    .icon(IconName::ChevronDown)
                    .label(current_label)
                    .dropdown_menu(move |menu, _, _| {
                        let mut menu = menu;
                        for v in LANG_CODES {
                            let checked = language == v;
                            let weak_item = weak.clone();
                            menu = menu.item(
                                PopupMenuItem::new(format!("{} ({v})", language_label(v)))
                                    .checked(checked)
                                    .on_click(move |_, _, cx| {
                                        if let Some(form) = weak_item.upgrade() {
                                            form.update(cx, |form, cx| {
                                                form.language = v.to_string();
                                                form.field_errors.remove("language");
                                                form.dirty = true;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            );
                        }
                        menu
                    })
                    .anchor(Anchor::TopLeft),
            )
            // 语言为下拉选择（无 Input Change 事件），错误在选中语言时清除
            .when_some(
                self.field_errors.get("language").map(|e| e.as_str()),
                |this, e| {
                    this.child(
                        div()
                            .text_size(px(super::tokens::TS_XS))
                            .text_color(cx.theme().danger)
                            .child(e.to_string()),
                    )
                },
            )
            .into_any_element()
    }

    /// 连接类型分段按钮
    fn render_conn_type(
        weak: &WeakEntity<Self>,
        conn_type: &str,
        cx: &Context<Self>,
    ) -> AnyElement {
        v_flex()
            .gap_1()
            .child(
                div()
                    .text_size(px(super::tokens::TS_SM))
                    .text_color(super::tokens::text_secondary(cx))
                    .child(t("连接类型")),
            )
            .child(
                h_flex()
                    .gap(px(6.))
                    .child(
                        div()
                            .id("conn-type-direct")
                            .px_3()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(super::tokens::TS_BASE))
                            .map(|this| {
                                if conn_type == "direct" {
                                    this.bg(cx.theme().primary)
                                        .text_color(cx.theme().primary_foreground)
                                } else {
                                    this.bg(cx.theme().secondary)
                                        .text_color(cx.theme().foreground)
                                }
                            })
                            .child(t("直连"))
                            .on_click({
                                let weak = weak.clone();
                                move |_, _, cx| {
                                    if let Some(form) = weak.upgrade() {
                                        form.update(cx, |form, cx| {
                                            form.connection_type = "direct".into();
                                            form.dirty = true;
                                            cx.notify();
                                        });
                                    }
                                }
                            }),
                    )
                    .child(
                        div()
                            .id("conn-type-lb")
                            .px_3()
                            .h(px(28.))
                            .flex()
                            .items_center()
                            .rounded_md()
                            .cursor_pointer()
                            .text_size(px(super::tokens::TS_BASE))
                            .map(|this| {
                                if conn_type == "load_balancing" {
                                    this.bg(cx.theme().primary)
                                        .text_color(cx.theme().primary_foreground)
                                } else {
                                    this.bg(cx.theme().secondary)
                                        .text_color(cx.theme().foreground)
                                }
                            })
                            .child(t("负载均衡"))
                            .on_click({
                                let weak = weak.clone();
                                move |_, _, cx| {
                                    if let Some(form) = weak.upgrade() {
                                        form.update(cx, |form, cx| {
                                            form.connection_type = "load_balancing".into();
                                            form.dirty = true;
                                            cx.notify();
                                        });
                                    }
                                }
                            }),
                    ),
            )
            .into_any_element()
    }

    /// 连接页内容
    fn render_conn_tab(&self, weak: &WeakEntity<Self>, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        // 系统标识 : 连接名 = 3 : 7（与 Tauri 版一致）
                        div().flex_grow(3.).child(Self::render_field(
                            t("系统标识"),
                            true,
                            Input::new(&self.system_id),
                            self.field_errors.get("system_id").map(|e| e.as_str()),
                            cx,
                        )),
                    )
                    .child(div().flex_grow(7.).min_w_0().child(Self::render_field(
                        t("连接名"),
                        false,
                        Input::new(&self.connection_id),
                        None,
                        cx,
                    ))),
            )
            .child(Self::render_conn_type(weak, &self.connection_type, cx))
            // 按连接类型显示对应字段
            .when(self.connection_type == "direct", |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_grow(7.).min_w_0().child(Self::render_field(
                            t("应用服务器"),
                            true,
                            Input::new(&self.app_server),
                            self.field_errors.get("app_server").map(|e| e.as_str()),
                            cx,
                        )))
                        .child(div().flex_grow(3.).child(Self::render_field(
                            t("实例编号"),
                            true,
                            Input::new(&self.system_number),
                            self.field_errors.get("system_number").map(|e| e.as_str()),
                            cx,
                        ))),
                )
            })
            .when(self.connection_type == "load_balancing", |this| {
                this.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_grow(7.).min_w_0().child(Self::render_field(
                            t("消息服务器"),
                            true,
                            Input::new(&self.message_server),
                            self.field_errors.get("message_server").map(|e| e.as_str()),
                            cx,
                        )))
                        .child(div().flex_grow(3.).child(Self::render_field(
                            t("登录组"),
                            true,
                            Input::new(&self.logon_group),
                            self.field_errors.get("logon_group").map(|e| e.as_str()),
                            cx,
                        ))),
                )
            })
            .when(
                self.connection_type == "load_balancing" && !self.message_server_port.is_empty(),
                |section| {
                    section.child(
                        v_flex()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(super::tokens::TS_SM))
                                    .text_color(super::tokens::text_secondary(cx))
                                    .child(t("消息服务器端口（只读）")),
                            )
                            .child(div().child(self.message_server_port.clone())),
                    )
                },
            )
            .child(Self::render_field(
                t("路由字符串"),
                false,
                Input::new(&self.saprouter),
                None,
                cx,
            ))
            .child(Self::render_field(
                t("描述"),
                false,
                Input::new(&self.description),
                None,
                cx,
            ))
            .child(self.render_gui_binding(weak, cx))
            .child(self.render_post_login_row(weak.clone(), cx))
            .into_any_element()
    }

    fn render_gui_binding(&self, weak: &WeakEntity<Self>, cx: &Context<Self>) -> impl IntoElement {
        let displayed = self
            .sap_gui_path
            .clone()
            .unwrap_or_else(|| t("跟随本机默认").to_string());
        let detected = self.detected_gui_path.clone();
        let weak = weak.clone();
        v_flex()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(div().font_weight(FontWeight::SEMIBOLD).child("SAP GUI"))
            .child(
                div()
                    .text_color(super::tokens::text_secondary(cx))
                    .child(displayed)
                    .truncate(),
            )
            .child(
                Button::new("connection-gui-select")
                    .small()
                    .outline()
                    .label(t("选择 GUI 安装"))
                    .dropdown_menu(move |menu, _, _| {
                        let default_form = weak.clone();
                        let browse_form = weak.clone();
                        let mut menu = menu.item(PopupMenuItem::new(t("跟随本机默认")).on_click(
                            move |_, _, cx| {
                                if let Some(form) = default_form.upgrade() {
                                    form.update(cx, |form, cx| {
                                        form.set_gui_path(None);
                                        cx.notify();
                                    });
                                }
                            },
                        ));
                        if let Some(path) = detected.clone() {
                            let detected_form = weak.clone();
                            menu = menu.item(PopupMenuItem::new(t("绑定已检测到的安装")).on_click(
                                move |_, window, cx| {
                                    if let Some(form) = detected_form.upgrade() {
                                        form.update(cx, |form, cx| {
                                            form.choose_gui_path(&path, window, cx)
                                        });
                                    }
                                },
                            ));
                        }
                        menu.item(PopupMenuItem::new(t("浏览 sapshcut.exe…")).on_click(
                            move |_, window, cx| {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("SAP GUI", &["exe"])
                                    .pick_file()
                                {
                                    if let Some(form) = browse_form.upgrade() {
                                        form.update(cx, |form, cx| {
                                            form.choose_gui_path(
                                                &path.to_string_lossy(),
                                                window,
                                                cx,
                                            )
                                        });
                                    }
                                }
                            },
                        ))
                    }),
            )
    }

    fn set_gui_path(&mut self, path: Option<String>) {
        if self.sap_gui_path != path {
            self.sap_gui_path = path;
            self.dirty = true;
        }
    }

    fn choose_gui_path(&mut self, path: &str, window: &mut Window, cx: &mut Context<Self>) {
        match sap_backend::sap_automation::validate_gui_launcher(path) {
            Ok(path) => {
                self.set_gui_path(Some(path.to_string_lossy().into_owned()));
                cx.notify();
            }
            Err(_) => super::show_operation_error(
                window,
                cx,
                t("SAP GUI 安装不可用"),
                t("所选目录应包含 sapshcut.exe 和 sapgui.exe。").to_string(),
                t("请从 SAP GUI 安装目录选择 sapshcut.exe。"),
            ),
        }
    }

    fn render_login_secret(&self, cx: &Context<Self>) -> AnyElement {
        let (saved, rotation) = self.saved_login_for_form(cx);
        let has_saved = !saved.is_empty();
        let input = self.password.read(cx);
        let masked = input.presentation().is_masked();
        let toggle = Button::new("form-secret-eye")
            .xsmall()
            .text()
            .icon(if masked {
                IconName::Eye
            } else {
                IconName::EyeOff
            })
            .accessibility_label(if masked {
                t("显示密码")
            } else {
                t("隐藏密码")
            })
            .disabled(self.secret_busy || (input.value().is_empty() && !has_saved))
            .on_click(cx.listener(|form, _, window, cx| form.toggle_login_secret(window, cx)));
        let generator = h_flex()
            .gap_2()
            .flex_wrap()
            .items_center()
            .child(
                Button::new("form-generate-secret")
                    .small()
                    .label(t("生成密码"))
                    .disabled(self.secret_busy)
                    .on_click(cx.listener(|form, _, window, cx| form.generate_secret(window, cx))),
            )
            .child(
                h_flex().gap_1().items_center().child(t("长度")).child(
                    div().w(px(48.)).child(
                        Input::new(&self.generator_length)
                            .small()
                            .disabled(self.secret_busy),
                    ),
                ),
            )
            .child(
                h_flex().gap_1().items_center().child(t("特殊字符")).child(
                    Switch::new("form-generator-symbols")
                        .checked(self.generator_symbols)
                        .disabled(self.secret_busy)
                        .on_click(cx.listener(|form, _, _, cx| {
                            form.generator_symbols = !form.generator_symbols;
                            cx.notify();
                        })),
                ),
            );
        v_flex()
            .gap_2()
            .child(Self::render_field(
                t("SAP 密码"),
                false,
                Input::new(&self.password)
                    .readonly(self.secret_busy)
                    .suffix(toggle),
                self.field_errors.get("password").map(String::as_str),
                cx,
            ))
            .child(generator.text_size(px(super::tokens::TS_SM)))
            .when(self.generated, |this| {
                this.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t("请先在 SAP 更换密码，成功后再保存到管理器。")),
                )
            })
            .when(has_saved, |this| {
                this.child(self.render_secret_history(rotation, cx))
            })
            .into_any_element()
    }

    fn render_secret_history(
        &self,
        rotation: Option<&sap_backend::models::PasswordRotation>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let changed = rotation
            .map(|rotation| local_timestamp(rotation.saved_at))
            .unwrap_or_else(|| t("未知").into());
        let history = rotation
            .map(|rotation| rotation.history.as_slice())
            .unwrap_or_default();
        v_flex()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(tf("上次更换时间 {time}", &[&changed])),
            )
            .child(
                Button::new("form-secret-history")
                    .small()
                    .ghost()
                    .icon(if self.history_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .label(t("历史密码"))
                    .on_click(cx.listener(|form, _, _, cx| {
                        form.history_open = !form.history_open;
                        form.visible_history = None;
                        cx.notify();
                    })),
            )
            .when(self.history_open, |this| {
                this.when(history.is_empty(), |this| {
                    this.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t("暂无历史密码")),
                    )
                })
                .children(history.iter().enumerate().map(|(index, entry)| {
                    let visible = self
                        .visible_history
                        .as_ref()
                        .filter(|(position, _)| *position == index);
                    h_flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            v_flex()
                                .min_w_0()
                                .gap_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(tf(
                                            "替换于 {time}",
                                            &[&local_timestamp(entry.replaced_at)],
                                        )),
                                )
                                .child(div().child(visible.map_or_else(
                                    || "••••••••".into(),
                                    |(_, value)| value.as_str().to_owned(),
                                ))),
                        )
                        .child(
                            Button::new(format!("form-secret-history-eye-{index}"))
                                .xsmall()
                                .text()
                                .icon(if visible.is_some() {
                                    IconName::EyeOff
                                } else {
                                    IconName::Eye
                                })
                                .accessibility_label(if visible.is_some() {
                                    t("隐藏历史密码")
                                } else {
                                    t("显示历史密码")
                                })
                                .disabled(self.secret_busy)
                                .on_click(cx.listener(move |form, _, window, cx| {
                                    if form
                                        .visible_history
                                        .as_ref()
                                        .is_some_and(|(position, _)| *position == index)
                                    {
                                        form.visible_history = None;
                                        cx.notify();
                                    } else {
                                        form.run_secret_action(
                                            SecretAction::History(index),
                                            window,
                                            cx,
                                        );
                                    }
                                })),
                        )
                }))
            })
            .into_any_element()
    }

    /// 凭据页内容
    fn render_cred_tab(&self, weak: &WeakEntity<Self>, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .gap_3()
            .child(Self::render_field(
                t("业务名称"),
                false,
                Input::new(&self.display_name),
                None,
                cx,
            ))
            .child(Self::render_field(
                t("图标字符（可选）"),
                false,
                Input::new(&self.icon_character),
                self.field_errors.get("icon_character").map(String::as_str),
                cx,
            ))
            .child(Self::render_choice_row(
                weak,
                t("环境"),
                ENV_CODES
                    .iter()
                    .map(|v| {
                        (
                            v.to_string(),
                            environment_label(v).to_string(),
                            self.environment == *v,
                        )
                    })
                    .collect(),
                cx,
                |form, v| {
                    form.environment = v;
                    form.dirty = true;
                },
            ))
            .child(Self::render_field(
                t("集团"),
                true,
                Input::new(&self.client),
                self.field_errors.get("client").map(|e| e.as_str()),
                cx,
            ))
            .child(Self::render_field(
                if self.snc_enabled {
                    t("SNC 账户")
                } else {
                    t("用户名")
                },
                self.snc_enabled,
                Input::new(&self.username),
                self.field_errors.get("username").map(|e| e.as_str()),
                cx,
            ))
            .child(self.render_login_secret(cx))
            .child(self.render_lang_row(weak.clone(), cx))
            .into_any_element()
    }

    /// 登录后动作：类型分段选择（无/事务码/报表/命令）+ 选中时的内容输入框。
    /// 登录成功后以 sapshcut -type/-command 直达对应功能。
    fn render_post_login_row(&self, weak: WeakEntity<Self>, cx: &Context<Self>) -> AnyElement {
        let tpe = self.post_login_action_type.as_str();
        let options = vec![
            (String::new(), t("无").to_string(), tpe.is_empty()),
            (
                "transaction".to_string(),
                t("事务码").to_string(),
                tpe == "transaction",
            ),
            ("report".to_string(), t("报表").to_string(), tpe == "report"),
            (
                "command".to_string(),
                t("命令").to_string(),
                tpe == "command",
            ),
        ];
        // InputState 的 placeholder 为创建期固定值（如 SE38），类型说明用 hint 小字动态展示

        v_flex()
            .gap_1()
            .child(Self::render_choice_row(
                &weak,
                t("登录后动作"),
                options,
                cx,
                |form, value| {
                    form.post_login_action_type = value;
                    form.dirty = true;
                },
            ))
            .when(!tpe.is_empty(), |this| {
                // 类型说明小字（InputState placeholder 为创建期固定值，无法动态切换）
                let hint = match tpe {
                    "report" => t("填写报表程序名"),
                    "command" => t("填写 ok-code（可含空格）"),
                    _ => t("登录后直达该事务码"),
                };
                this.child(
                    div()
                        .text_size(px(super::tokens::TS_XS))
                        .text_color(super::tokens::text_secondary(cx))
                        .child(hint.to_string()),
                )
                .child(Input::new(&self.post_login_action))
            })
            .into_any_element()
    }

    /// 分组下拉（弹窗底部左下角）
    fn render_group_select(&self, weak: WeakEntity<Self>) -> impl IntoElement + use<> {
        let default_label = t("未分组");
        let current_label = match self.group_id.as_deref() {
            None | Some("") => default_label.to_string(),
            Some(gid) => self
                .custom_groups
                .iter()
                .find(|g| g.id == gid)
                .map(|g| g.group_name.clone())
                .unwrap_or_else(|| default_label.to_string()),
        };
        let group_id = self.group_id.clone();
        let custom_groups = self.custom_groups.clone();

        Button::new("form-group-select")
            .secondary()
            .small()
            .icon(IconName::FolderInput)
            .label(current_label)
            .dropdown_menu(move |menu, _, _| {
                let mut menu = menu.label(t("分组"));
                // 默认分组
                let checked = group_id.is_none() || group_id.as_deref() == Some("");
                let weak_default = weak.clone();
                menu = menu.item(PopupMenuItem::new(default_label).checked(checked).on_click(
                    move |_, _, cx| {
                        if let Some(form) = weak_default.upgrade() {
                            form.update(cx, |form, cx| {
                                form.group_id = None;
                                form.dirty = true;
                                cx.notify();
                            });
                        }
                    },
                ));
                // 自定义分组
                for g in custom_groups.iter().filter(|g| !g.archived) {
                    let checked = group_id.as_deref() == Some(g.id.as_str());
                    let gid = g.id.clone();
                    let weak_item = weak.clone();
                    menu = menu.item(
                        PopupMenuItem::new(g.group_name.clone())
                            .checked(checked)
                            .on_click(move |_, _, cx| {
                                if let Some(form) = weak_item.upgrade() {
                                    form.update(cx, |form, cx| {
                                        form.group_id = Some(gid.clone());
                                        form.dirty = true;
                                        cx.notify();
                                    });
                                }
                            }),
                    );
                }
                menu
            })
            .anchor(Anchor::TopLeft)
    }

    /// SNC 页内容
    fn render_snc_tab(&self, weak: &WeakEntity<Self>, cx: &Context<Self>) -> AnyElement {
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .py(px(2.))
                    .child(
                        v_flex().gap(px(2.)).child(
                            div()
                                .text_size(px(super::tokens::TS_BASE))
                                .text_color(cx.theme().foreground)
                                .child(t("启用 SNC")),
                        ),
                    )
                    .child(
                        Switch::new("snc-enabled")
                            .checked(self.snc_enabled)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.snc_enabled = !this.snc_enabled;
                                this.dirty = true;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.snc_enabled, |this| {
                this.child(Self::render_field(
                    t("SNC 名称"),
                    true,
                    Input::new(&self.snc_name),
                    self.field_errors.get("snc_name").map(|e| e.as_str()),
                    cx,
                ))
                .child(Self::render_choice_row(
                    weak,
                    t("保护质量（QOP）"),
                    SNC_QOP_VALUES
                        .iter()
                        .map(|v| {
                            (
                                v.to_string(),
                                format!("{} ({v})", snc_qop_label(v)),
                                self.snc_qop == *v,
                            )
                        })
                        .collect(),
                    cx,
                    |form, v| {
                        form.snc_qop = v;
                        form.dirty = true;
                    },
                ))
                .child(
                    h_flex()
                        .items_center()
                        .justify_between()
                        .py(px(2.))
                        .child(
                            v_flex()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_size(px(super::tokens::TS_BASE))
                                        .text_color(cx.theme().foreground)
                                        .child(t("SSO 免密登录")),
                                )
                                .child(
                                    div()
                                        .text_size(px(super::tokens::TS_XS))
                                        .text_color(cx.theme().muted_foreground)
                                        .child(t("启用后登录无需密码（使用 SNC 证书）")),
                                ),
                        )
                        .child(
                            Switch::new("snc-sso")
                                .checked(self.snc_sso)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.snc_sso = !this.snc_sso;
                                    this.dirty = true;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when(!self.snc_enabled, |this| {
                this.child(
                    v_flex()
                        .items_center()
                        .gap_2()
                        .py_6()
                        .child(
                            Icon::new(IconName::ShieldOff)
                                .size_6()
                                .text_color(cx.theme().muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(px(super::tokens::TS_SM))
                                .text_color(cx.theme().muted_foreground)
                                .child(t("未启用 SNC，使用密码登录")),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Render for CredentialForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let weak = cx.entity().downgrade();

        // 首次 render 挂输入框 Change 订阅（new() 阶段字段尚未构造完成）：
        // 任何输入改动置脏标记 + 清除该字段校验错误
        if !self.subscriptions_done {
            self.subscriptions_done = true;
            let inputs: Vec<(Entity<InputState>, Option<&'static str>)> = vec![
                (self.display_name.clone(), None),
                (self.icon_character.clone(), Some("icon_character")),
                (self.system_id.clone(), Some("system_id")),
                (self.connection_id.clone(), None),
                (self.client.clone(), Some("client")),
                (self.username.clone(), Some("username")),
                (self.password.clone(), Some("password")),
                (self.app_server.clone(), Some("app_server")),
                (self.system_number.clone(), Some("system_number")),
                (self.message_server.clone(), Some("message_server")),
                (self.logon_group.clone(), Some("logon_group")),
                (self.saprouter.clone(), None),
                (self.description.clone(), None),
                (self.snc_name.clone(), Some("snc_name")),
                (self.post_login_action.clone(), None),
            ];
            for (entity, key) in inputs {
                cx.subscribe_in(
                    &entity,
                    window,
                    move |this, _, event: &InputEvent, window, cx| {
                        if let InputEvent::Change = event {
                            this.dirty = true;
                            if let Some(k) = key {
                                this.field_errors.remove(k);
                                if matches!(k, "system_id" | "client" | "username") {
                                    this.hide_login_secrets(window, cx);
                                    this.history_open = false;
                                    let saved = !this.saved_login_for_form(cx).0.is_empty();
                                    let clear_generated = this.generated;
                                    this.generated = false;
                                    this.password.update(cx, |input, cx| {
                                        if clear_generated {
                                            input.set_value("", window, cx);
                                        }
                                        input.set_placeholder(
                                            if saved {
                                                t("留空保持不变")
                                            } else {
                                                t("密码")
                                            },
                                            window,
                                            cx,
                                        );
                                    });
                                }
                                if k == "password" {
                                    this.showing_saved = false;
                                    this.generated = false;
                                }
                                cx.notify();
                            }
                        }
                    },
                )
                .detach();
            }
        }

        if self.saving {
            return v_flex()
                .absolute()
                .inset_0()
                .track_focus(&self.focus_handle)
                .items_center()
                .justify_center()
                .gap_2()
                .child(gpui_kit::component::spinner::Spinner::new())
                .child(t("正在保存…"))
                .into_any_element();
        }

        // 页签条（固定不滚动）
        let tabs = Self::render_tabs(&weak, self.active_tab, cx);
        // 内容卡片：白底 + 边框 + 内边距，让表单区域和面板背景区分开
        let content = v_flex()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(cx.theme().radius)
            .p_4()
            .child(match self.active_tab {
                "conn" => self.render_conn_tab(&weak, cx),
                "cred" => self.render_cred_tab(&weak, cx),
                _ => self.render_snc_tab(&weak, cx),
            });
        // 页脚：左分组下拉 + 右操作按钮（flex_none 不随内容移动）
        let footer = h_flex()
            .flex_none()
            .items_center()
            .justify_between()
            .gap_2()
            .pt_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .min_w_0()
                    .child(self.render_group_select(weak.clone())),
            )
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .flex_none()
                    .child(
                        Button::new("form-cancel")
                            .label(t("取消"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                // 有未保存修改先确认（审计 P0-2），无修改直接关闭
                                this.request_close(window, cx);
                            })),
                    )
                    .child(
                        Button::new("form-save")
                            .label(t("保存"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(false, window, cx);
                            })),
                    )
                    .child(
                        Button::new("form-save-and-login")
                            .primary()
                            .disabled(
                                self.weak_main
                                    .upgrade()
                                    .is_some_and(|page| page.read(cx).is_logging_in()),
                            )
                            .label(t("保存并登录"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(true, window, cx);
                            })),
                    ),
            );

        // 根节点 absolute().inset_0() 锚定面板容器（绕过 Entity 边界高度链断裂），
        // 页签/页脚固定，内容卡片内部滚动 → 页脚不随页签切换跳动、不贴面板边缘；
        // 键盘：Ctrl+Enter 保存 / Esc 取消（脏检查），stop_propagation 防止
        // SapApp 根级 Esc 处理直接关面板（审计 P0-2）
        v_flex()
            .absolute()
            .inset_0()
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let key = event.keystroke.key.as_str();
                if event.keystroke.modifiers.control && key == "enter" {
                    cx.stop_propagation();
                    this.save(false, window, cx);
                } else if key == "escape" {
                    cx.stop_propagation();
                    this.request_close(window, cx);
                }
            }))
            // 面板四周留白：页签不贴顶、页脚不贴左右下边缘
            .px_3()
            .pt(px(10.))
            .pb_3()
            .gap_2()
            .child(tabs)
            .child(
                div()
                    .id("form-content")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.content_scroll)
                    .relative()
                    .vertical_scrollbar(&self.content_scroll)
                    .child(content),
            )
            .child(footer)
            .into_any_element()
    }
}

fn local_timestamp(value: chrono::DateTime<chrono::Utc>) -> String {
    value
        .with_timezone(&chrono::Local)
        .format("%Y-%m-%d %H:%M:%S")
        .to_string()
}

fn valid_client(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|digit| digit.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::{Credential, CredentialForm, MainPage, MasterSecret};
    use crate::state::AppState;
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{AppContext as _, TestAppContext, TestDispatcher};

    #[test]
    fn editor_eye_reveals_saved_value_and_generation_creates_an_unsaved_draft() {
        use gpui_kit::{px, size};

        const MASTER: &str = "offline-editor-fixture";
        const SAVED: &str = "offline-login-fixture";
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        let saved = cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            let mut store = AppState::global(cx).store.lock();
            let saved = Credential {
                id: "eye-offline".into(),
                connection_id: "QAS".into(),
                system_id: "QAS".into(),
                client: "030".into(),
                username: "DEMO".into(),
                encrypted_password: sap_backend::storage::encrypt_credential_password(&store, MASTER, SAVED).unwrap(),
                ..Default::default()
            };
            store.credentials = vec![saved.clone()];
            saved
        });
        let mut editor = None;
        let (_, view) = cx.add_window_view(|window, cx| {
            let main = cx.new(|cx| MainPage::new(MasterSecret::new(MASTER.into()), window, cx));
            let form = cx.new(|cx| CredentialForm::new(
                Some(saved), MasterSecret::new(MASTER.into()), main.downgrade(), window, cx,
            ));
            editor = Some(form.clone());
            Root::new(form, window, cx)
        });
        let editor = editor.unwrap();
        view.simulate_resize(size(px(470.), px(940.)));
        for (generate, revealed) in [(false, true), (false, false), (true, true)] {
            view.update(|window, cx| {
                window.draw(cx).clear(cx);
                editor.update(cx, |form, cx| {
                    if generate {
                        form.generate_secret(window, cx);
                    } else {
                        form.toggle_login_secret(window, cx);
                    }
                });
            });
            view.run_until_parked();
            view.update(|window, cx| {
                assert!(!window.has_active_dialog(cx));
                let form = editor.read(cx);
                let input = form.password.read(cx);
                assert_eq!(!input.presentation().is_masked(), revealed);
                if generate {
                    assert!(form.is_dirty());
                    let draft = form.collect(cx);
                    assert_eq!(draft.password.len(), 16);
                    assert!(draft.password != SAVED);
                } else {
                    assert!(!form.is_dirty());
                    assert!(form.collect(cx).password.is_empty());
                    assert!(input.value().as_str() == if revealed { SAVED } else { "" });
                }
            });
        }
    }

    #[test]
    fn manual_lock_prompts_and_keeps_unsaved_credentials_when_cancelled() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });
        let mut app_handle = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let app = cx.new(|cx| super::super::SapApp::new(window, cx));
            app.update(cx, |app, cx| {
                app.unlock(super::MasterSecret::new("offline test".into()), window, cx);
                app.open_credential_inplace(None, window, cx);
            });
            app_handle = Some(app.clone());
            Root::new(app, window, cx)
        });
        let app = app_handle.expect("app created");
        cx.update(|window, cx| {
            let editor = app.read(cx).active_form().expect("credential form opened");
            editor.update(cx, |form, cx| {
                form.client.update(cx, |input, cx| input.set_value("030", window, cx));
                form.dirty = true;
            });
            app.update(cx, |app, cx| {
                app.lock_app_action(&super::super::LockApp, window, cx);
            });
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            assert!(app.read(cx).main_page.is_some());
            assert!(app.read(cx).active_form().is_some());
            assert_eq!(editor.read(cx).client.read(cx).value().as_str(), "030");
        });
    }

    #[test]
    fn invalid_group_prompts_and_retains_landscape_draft() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });

        let mut editor = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let main =
                cx.new(|cx| MainPage::new(MasterSecret::new("demo only".into()), window, cx));
            let form = cx.new(|cx| {
                CredentialForm::new(
                    Some(Credential {
                        connection_id: "Offline Example".into(),
                        uuid: "example-service".into(),
                        client: "03".into(),
                        system_id: "DEV".into(),
                        app_server: "demo.invalid".into(),
                        system_number: "00".into(),
                        ..Credential::default()
                    }),
                    MasterSecret::new("demo only".into()),
                    main.downgrade(),
                    window,
                    cx,
                )
            });
            editor = Some(form.clone());
            Root::new(form, window, cx)
        });
        let editor = editor.expect("credential form created");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |form, cx| {
                form.mark_landscape_draft();
                form.save(false, window, cx);
                assert!(form.field_errors.contains_key("client"));
                assert!(!form.is_saving());
            });
            window.simulate_next_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            editor.update(cx, |form, cx| {
                assert_eq!(form.client.read(cx).value().as_str(), "03");
                form.client
                    .update(cx, |input, cx| input.set_value("030", window, cx));
                let demo_input = " leading and trailing ";
                form.password
                    .update(cx, |input, cx| input.set_value(demo_input, window, cx));
                let collected = form.collect(cx);
                assert_eq!(collected.client, "030");
                assert_eq!(collected.uuid, "example-service");
                assert_eq!(collected.password, demo_input);
            });
        });
    }

    #[test]
    fn invalid_icon_character_prompts_and_retains_input() {
        let mut cx = TestAppContext::build(TestDispatcher::new(0), None);
        cx.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
        });

        let mut editor = None;
        let (_root, cx) = cx.add_window_view(|window, cx| {
            let main =
                cx.new(|cx| MainPage::new(MasterSecret::new("demo only".into()), window, cx));
            let form = cx.new(|cx| {
                CredentialForm::new(
                    Some(Credential {
                        id: "offline-connection".into(),
                        connection_id: "Example QAS".into(),
                        icon_character: Some("测".into()),
                        client: "030".into(),
                        system_id: "QAS".into(),
                        app_server: "demo.invalid".into(),
                        system_number: "00".into(),
                        ..Credential::default()
                    }),
                    MasterSecret::new(String::new()),
                    main.downgrade(),
                    window,
                    cx,
                )
            });
            editor = Some(form.clone());
            Root::new(form, window, cx)
        });
        let editor = editor.expect("credential form created");
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            editor.update(cx, |form, cx| {
                assert_eq!(form.icon_character.read(cx).value().as_str(), "测");
                form.icon_character
                    .update(cx, |input, cx| input.set_value("QA", window, cx));
                form.save(false, window, cx);
                assert!(form.field_errors.contains_key("icon_character"));
                assert!(!form.is_saving());
            });
            window.simulate_next_frame(cx);
            assert!(window.has_active_dialog(cx));
            window.close_dialog(cx);
            editor.update(cx, |form, cx| {
                assert_eq!(form.icon_character.read(cx).value().as_str(), "QA");
                form.icon_character
                    .update(cx, |input, cx| input.set_value(" Q ", window, cx));
                assert_eq!(form.collect(cx).icon_character.as_deref(), Some("Q"));
                form.icon_character
                    .update(cx, |input, cx| input.set_value("", window, cx));
                assert!(form.collect(cx).icon_character.is_none());
            });
        });
    }

    #[test]
    fn client_preserves_leading_zeros_and_requires_three_ascii_digits() {
        for valid in ["000", "030", "300"] {
            assert!(super::valid_client(valid));
        }
        for invalid in ["", "30", "0300", "0 0", "０３０", "-30"] {
            assert!(!super::valid_client(invalid));
        }
    }
}
