use super::{
    i18n::{t, tf},
    show_operation_error,
};
use crate::state::AppState;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, WindowExt as _,
};
use gpui_kit::*;
use sap_backend::{commands::CmdResult, sap_gui_download::Package};

#[derive(Default)]
struct DownloadState {
    subscription_url: Option<String>,
    busy: bool,
}

impl Global for DownloadState {}

pub(super) fn set_subscription_package(cx: &mut App, url: Option<String>) {
    cx.default_global::<DownloadState>().subscription_url = url;
}

pub(super) fn show_missing(window: &mut Window, cx: &mut App) {
    let manual_install = t(
        "可从组织提供的渠道自行下载并安装。安装后，若仍未检测到，请在设置中浏览选择 sapshcut.exe。",
    );
    let local_url = AppState::global(cx)
        .store
        .lock()
        .settings
        .sap_gui_download_url
        .clone();
    let state = cx.default_global::<DownloadState>();
    let (url, source) = if let Some(url) = local_url {
        (Some(url), t("本机设置"))
    } else {
        (state.subscription_url.clone(), t("事业部连接清单"))
    };
    if state.busy {
        window.push_notification(t("SAP GUI 安装包正在下载…"), cx);
        return;
    }
    let Some(url) = url else {
        show_operation_error(
            window,
            cx,
            t("未检测到 SAP GUI"),
            t("未配置 SAP GUI 安装包下载地址。也可在设置中填写下载地址后重试。").to_owned(),
            manual_install,
        );
        return;
    };
    let package = match Package::parse(&url) {
        Ok(package) => package,
        Err(error) => {
            show_operation_error(
                window,
                cx,
                t("安装包下载地址无效"),
                format!(
                    "{} {}",
                    error,
                    t("请检查设置或事业部连接清单中的安装包下载地址。")
                ),
                manual_install,
            );
            return;
        }
    };
    let message = tf(
        "安装包来自{source}（{host}）。请确认这是你信任的来源。",
        &[source, &package.origin()],
    );
    window.open_dialog(cx, move |dialog, _, _| {
        let url = url.clone();
        let message = message.clone();
        dialog
            .title(t("未检测到 SAP GUI"))
            .min_w(px(340.))
            .on_ok(|_, _, _| false)
            .content(move |content, _, _| {
                let url = url.clone();
                content.child(
                    v_flex()
                        .debug_selector(|| "sap-gui-download-offer".into())
                        .gap_3()
                        .child(div().child(message.clone()))
                        .child(div().child(manual_install))
                        .child(
                            h_flex()
                                .justify_end()
                                .flex_wrap()
                                .gap_2()
                                .child(
                                    Button::new("sap-gui-download-cancel")
                                        .label(t("我自行下载安装"))
                                        .on_click(|_, window, cx| window.close_dialog(cx)),
                                )
                                .child(
                                    Button::new("sap-gui-download-confirm")
                                        .primary()
                                        .label(t("下载 SAP GUI"))
                                        .on_click(move |_, window, cx| {
                                            window.close_dialog(cx);
                                            if let Ok(package) = Package::parse(&url) {
                                                download(package, window, cx);
                                            }
                                        }),
                                ),
                        ),
                )
            })
    });
}

fn download(package: Package, window: &mut Window, cx: &mut App) {
    let state = cx.default_global::<DownloadState>();
    if state.busy {
        return;
    }
    state.busy = true;
    let app = cx.to_async();
    window
        .spawn(cx, async move |cx| {
            let extension = package.extension();
            let destination = cx
                .background_executor()
                .spawn(async move {
                    rfd::FileDialog::new()
                        .set_title(t("保存 SAP GUI 安装包"))
                        .add_filter("SAP GUI", &[extension])
                        .set_file_name(format!("SAP-GUI.{extension}"))
                        .save_file()
                })
                .await;
            let result: CmdResult<_> = if let Some(mut path) = destination {
                if path.extension().is_none() {
                    path.set_extension(extension);
                }
                let _ = cx.update(|window, cx| {
                    window.push_notification(t("SAP GUI 安装包正在下载…"), cx)
                });
                cx.background_executor()
                    .spawn(async move {
                        package.download(&path)?;
                        Ok(Some(path))
                    })
                    .await
            } else {
                Ok(None)
            };
            // The initiating quick-login window may disappear while a download is running.
            app.update_global::<DownloadState, _>(|state, _| state.busy = false);
            let show_result = |window: &mut Window, cx: &mut App| match &result {
                Ok(Some(path)) => show_operation_error(
                    window,
                    cx,
                    t("SAP GUI 安装包已下载"),
                    path.to_string_lossy().into_owned(),
                    t("请打开保存位置，按组织的安装说明完成安装后再检查。"),
                ),
                Ok(None) => {}
                Err(error) => show_operation_error(
                    window,
                    cx,
                    t("SAP GUI 安装包下载失败"),
                    error.to_string(),
                    t("请检查网络、下载地址和保存位置后重试。"),
                ),
            };
            if cx.update(show_result).is_err() {
                let weak_app = app.read_global::<AppState, _>(|state, _| state.weak_app.clone());
                if let Some(app) = weak_app {
                    let _ = app.update_in(cx, |_, window, cx| {
                        if !matches!(&result, Ok(None)) {
                            crate::native_integration::show_main_window(window);
                            show_result(window, cx);
                        }
                    });
                }
            }
        })
        .detach();
}

#[cfg(test)]
mod tests {
    use super::{set_subscription_package, show_missing};
    use crate::state::AppState;
    use gpui_kit::component::{Root, WindowExt as _};
    use gpui_kit::{
        div, AppContext as _, Context, IntoElement, Render, TestAppContext, TestDispatcher, Window,
    };

    struct EmptyView;

    impl Render for EmptyView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    #[test]
    fn missing_gui_offers_download_only_with_configured_source() {
        let mut test = TestAppContext::build(TestDispatcher::new(0), None);
        test.update(|cx| {
            gpui_kit::init(cx);
            AppState::init(cx);
            AppState::global(cx)
                .store
                .lock()
                .settings
                .sap_gui_download_url = None;
        });
        let (_, visual) = test.add_window_view(|window, cx| {
            let view = cx.new(|_| EmptyView);
            Root::new(view, window, cx)
        });
        visual.update(|window, cx| {
            show_missing(window, cx);
            assert!(window.has_active_dialog(cx));
            window.draw(cx).clear(cx);
        });
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("sap-gui-download-offer").is_none());
        visual.update(|window, cx| {
            window.close_dialog(cx);
            set_subscription_package(cx, Some("https://sap.example.invalid/SAP-GUI.exe".into()));
            show_missing(window, cx);
            assert!(window.has_active_dialog(cx));
            window.draw(cx).clear(cx);
        });
        #[cfg(debug_assertions)]
        assert!(visual.debug_bounds("sap-gui-download-offer").is_some());
        visual.simulate_keystrokes("enter");
        visual.update(|window, cx| assert!(window.has_active_dialog(cx)));
    }
}
