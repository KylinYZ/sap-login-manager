//! 解锁页 / 首次设置主密码页
//!
//! 对应 Tauri 版 `SetupPage` + `UnlockPage`（src/components/common.tsx）
//! - 首次使用：主密码 + 确认密码 + 创建按钮
//! - 已有主密码：主密码 + 解锁按钮

use super::i18n::t;
use super::MasterSecret;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState},
    v_flex, ActiveTheme as _, Disableable as _, Icon, WindowExt as _,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};
use zeroize::Zeroizing;

use crate::state::AppState;
use sap_backend::commands::{auth, CommandError};

#[derive(Default)]
struct AuthenticationPending(Rc<Cell<bool>>);

impl Global for AuthenticationPending {}

pub(super) fn authentication_pending(cx: &App) -> bool {
    cx.try_global::<AuthenticationPending>()
        .is_some_and(|pending| pending.0.get())
}

pub(super) struct AuthenticationJob(Rc<Cell<bool>>);

impl AuthenticationJob {
    pub(super) fn begin(cx: &mut App) -> Self {
        let flag = cx.default_global::<AuthenticationPending>().0.clone();
        flag.set(true);
        Self(flag)
    }
}

impl Drop for AuthenticationJob {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

/// 解锁页（含首次设置主密码模式）
pub struct UnlockPage {
    focus_handle: FocusHandle,
    /// 尚未设置主密码（首次使用）
    is_setup: bool,
    /// 主密码输入
    password: Entity<InputState>,
    /// 确认密码输入（仅首次设置显示）
    confirm: Entity<InputState>,
    submitting: bool,
    /// 根视图弱引用（解锁成功后切换路由）
    weak_app: WeakEntity<crate::ui::SapApp>,
}

impl UnlockPage {
    pub fn new(
        is_setup: bool,
        weak_app: WeakEntity<crate::ui::SapApp>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t("主密码"))
        });
        // 默认聚焦密码框
        password.update(cx, |state, cx| state.focus(window, cx));

        let confirm = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(t("确认密码"))
        });

        // 回车和按钮共用提交入口。
        cx.subscribe_in(
            &password,
            window,
            |this, _, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit(window, cx);
                }
            },
        )
        .detach();
        cx.subscribe_in(&confirm, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.submit(window, cx);
            }
        })
        .detach();

        Self {
            focus_handle: cx.focus_handle(),
            is_setup,
            password,
            confirm,
            submitting: false,
            weak_app,
        }
    }

    #[cfg(windows)]
    pub(super) fn start_auto_unlock(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_setup || authentication_pending(cx) {
            return;
        }
        let store = AppState::global(cx).store.clone();
        if store.init_error().is_some() {
            return;
        }
        let job = AuthenticationJob::begin(cx);
        self.submitting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, window| {
            let result = window.background_executor().spawn(async move {
                auth::try_auto_unlock(&store).map(|master| {
                    master.map(|mut master| MasterSecret::new(std::mem::take(&mut *master)))
                })
            }).await;
            drop(job);
            let _ = this.update_in(window, |page, window, cx| {
                page.submitting = false;
                cx.notify();
                let Some(app) = page.weak_app.upgrade() else { return };
                let root = app.read(cx);
                if root.main_page.is_some() || root.unlock_page.entity_id() != cx.entity_id() {
                    return;
                }
                match result {
                    Ok(Some(master)) => page.on_unlocked(master, window, cx),
                    Ok(None) => {},
                    Err(error) => super::show_operation_error(
                        window, cx, t("自动解锁失败"),
                        if matches!(error, CommandError::BadMasterPassword) {
                            t("当前 Windows 用户无法使用保存的解锁信息。").into()
                        } else {
                            error.to_string()
                        },
                        t("请使用主密码解锁，再到设置中重新开启自动解锁。"),
                    ),
                }
            });
        }).detach();
    }

    /// 提交：首次设置 → 创建主密码；否则 → 校验解锁。
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if authentication_pending(cx) || window.has_active_dialog(cx) {
            return;
        }

        let mut pw = Zeroizing::new(self.password.read(cx).value().to_string());
        if pw.is_empty() {
            return self.fail(t("请输入主密码").into(), window, cx);
        }
        let is_setup = self.is_setup;
        if is_setup {
            if pw.chars().count() < 6 {
                return self.fail(t("主密码至少 6 位").into(), window, cx);
            }
            let confirm = Zeroizing::new(self.confirm.read(cx).value().to_string());
            if pw.as_str() != confirm.as_str() {
                return self.fail(t("两次输入的密码不一致").into(), window, cx);
            }
        }

        let job = AuthenticationJob::begin(cx);
        let store = AppState::global(cx).store.clone();
        self.submitting = true;
        cx.notify();
        cx.spawn_in(window, async move |this, window| {
            let result = window
                .background_executor()
                .spawn(async move {
                    let verified = if is_setup {
                        auth::set_master_password(&store, pw.as_str()).map(|()| true)
                    } else {
                        auth::verify_master_password(&store, pw.as_str())
                    }?;
                    Ok::<_, CommandError>(verified.then(|| MasterSecret::new(std::mem::take(&mut *pw))))
                })
                .await;
            drop(job);

            let _ = this.update_in(window, |page, window, cx| {
                page.submitting = false;
                cx.notify();
                let Some(app) = page.weak_app.upgrade() else {
                    return;
                };
                let root = app.read(cx);
                if root.main_page.is_some() || root.unlock_page.entity_id() != cx.entity_id() {
                    return;
                }
                match result {
                    Ok(Some(pw)) => page.on_unlocked(pw, window, cx),
                    Ok(None) => page.fail(t("主密码错误").into(), window, cx),
                    Err(e) => page.fail(e.to_string(), window, cx),
                }
            });
        })
        .detach();
    }

    fn fail(&self, message: String, window: &mut Window, cx: &mut Context<Self>) {
        let title = if self.is_setup {
            t("创建主密码失败")
        } else {
            t("解锁失败")
        };
        super::show_operation_error(window, cx, title, message, t("请根据提示排除问题后重试。"));
    }

    /// 解锁/创建成功：通知根视图切换到主界面（主密码以受保护类型传递）
    fn on_unlocked(&mut self, password: MasterSecret, window: &mut Window, cx: &mut Context<Self>) {
        // 成功路径同样要清输入缓冲：SapApp 会继续持有本页实体直到下次锁定，
        // 不清空则明文主密码在整个已解锁会话期间驻留 InputState。
        self.password
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        self.confirm
            .update(cx, |s, cx| s.set_value(String::new(), window, cx));
        if let Some(app) = self.weak_app.upgrade() {
            app.update(cx, |app, cx| app.unlock(password, window, cx));
        }
    }

    /// 密码输入框：浅色模式下 kit 默认底色 = theme.background（input.rs
    /// input_background() 浅色分支返回 background），与解锁页背景同源、
    /// 边界几乎不可辨（用户反馈"不够明显"）→ 白底 + 边框提升对比；
    /// 深色模式 input_background 已有层次，保持 kit 默认。
    fn password_input(&self, state: &Entity<InputState>, cx: &Context<Self>) -> Input {
        let input = Input::new(state).mask_toggle().disabled(self.submitting);
        if cx.theme().is_dark() {
            input
        } else {
            input.bg(gpui::white()).border_color(cx.theme().border)
        }
    }

    /// 蓝底白锁图标（对应 Tauri 版 56×56；圆角 v1.4.2 统一 R_BADGE 14，
    /// 与关于页 logo 徽章同值）
    fn lock_badge(cx: &Context<Self>) -> impl IntoElement {
        div()
            .size(px(56.))
            .rounded(px(super::tokens::R_BADGE))
            .bg(cx.theme().primary)
            .flex()
            .items_center()
            .justify_center()
            .child(
                Icon::new(IconName::Lock)
                    .size_7()
                    .text_color(cx.theme().primary_foreground),
            )
    }
}

impl Focusable for UnlockPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for UnlockPage {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let is_setup = self.is_setup;

        div()
            .id("unlock-page")
            .track_focus(&self.focus_handle)
            // Entity 边界高度链：用 absolute 锚定父容器（见 MEMORY.md 布局坑）
            .absolute()
            .inset_0()
            .bg(cx.theme().background)
            .child(
                v_flex()
                    .size_full()
                    // 标题栏由 SapApp 根视图统一渲染（自绘：锁定/置顶/窗口控制）
                    .child(
                        // 居中卡片
                        div()
                            .flex_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                v_flex()
                                    .w(px(380.))
                                    .items_center()
                                    .gap_2()
                                    .child(Self::lock_badge(cx))
                                    // 标题
                                    .child(
                                        div()
                                            .text_size(px(super::tokens::TS_XXL))
                                            .font_weight(FontWeight::BOLD)
                                            .text_color(cx.theme().foreground)
                                            .child("SAP Login Manager"),
                                    )
                                    // 副标题
                                    .child(
                                        div()
                                            .text_size(px(super::tokens::TS_MD))
                                            .text_color(cx.theme().muted_foreground)
                                            .child(if is_setup {
                                                t("设置主密码以保护您的凭据")
                                            } else {
                                                t("请输入主密码以解锁凭据")
                                            }),
                                    )
                                    // 输入框
                                    .child(
                                        v_flex()
                                            .gap_2()
                                            .w_full()
                                            .pt_5()
                                            .child(self.password_input(&self.password, cx))
                                            .when(is_setup, |this| {
                                                this.child(self.password_input(&self.confirm, cx))
                                            }),
                                    )
                                    // 主按钮
                                    .child(
                                        Button::new("submit")
                                            .primary()
                                            .label(if self.submitting {
                                                t("正在验证…")
                                            } else if is_setup {
                                                t("创建")
                                            } else {
                                                t("解锁")
                                            })
                                            .loading(self.submitting)
                                            .disabled(self.submitting)
                                            .w_full()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.submit(window, cx);
                                            })),
                                    )
                                    // 首次使用提示
                                    .when(is_setup, |this| {
                                        this.child(
                                            div()
                                                .text_size(px(super::tokens::TS_BASE))
                                                .text_color(cx.theme().muted_foreground)
                                                .line_height(relative(1.5))
                                                .text_center()
                                                .pt_3()
                                                .child(
                                                    t("主密码用于加密所有凭据，请妥善保管。忘记主密码将无法恢复数据。"),
                                                ),
                                        )
                                    }),
                            ),
                    ),
            )
    }
}
