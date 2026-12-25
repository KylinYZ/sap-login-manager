//! SAP GUI Scripting 模块：执行内核 + 原生动作模型 + .vbs 导入 + 存储。
//!
//! - `model`：与 SAP 录制 .vbs 解耦的原生动作模型
//! - `vbs`：解析 SAP 录制器生成的 .vbs
//! - `store`：按系统分目录的 JSON 脚本存储
//! - `com` / `engine`（仅 Windows）：COM 执行内核
//!
//! 设计要点：执行内核只在 Windows + 已启用 scripting 的 SAP GUI 环境下运行；
//! 模型 / 解析 / 存储为纯 Rust，可在任意平台编译与单测。

pub mod model;
pub mod runlog;
pub mod store;
pub mod vbs;

#[cfg(windows)]
pub mod com;
#[cfg(windows)]
pub mod engine;

use std::path::Path;

pub use model::{Script, ScriptAction};
pub use runlog::RunLog;

/// 默认执行延迟：等 SAP 界面加载完成（脚本可用 default_delay_ms 覆盖）
pub const DEFAULT_RUN_DELAY_MS: u64 = 3000;

/// 脚本执行错误。
#[derive(Debug)]
#[non_exhaustive]
pub enum ScriptError {
    Com(String),
    Assert(String),
    Parse(String),
    /// 保留原始 `std::io::Error` 作为 `source()`，不再压平成字符串
    Io(std::io::Error),
}

impl std::fmt::Display for ScriptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptError::Com(s) => write!(f, "COM 错误: {s}"),
            ScriptError::Assert(s) => write!(f, "断言失败: {s}"),
            ScriptError::Parse(s) => write!(f, "解析错误: {s}"),
            ScriptError::Io(e) => write!(f, "IO 错误: {e}"),
        }
    }
}

impl std::error::Error for ScriptError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ScriptError::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<std::io::Error> for ScriptError {
    fn from(e: std::io::Error) -> Self {
        ScriptError::Io(e)
    }
}

impl From<store::StoreError> for ScriptError {
    fn from(e: store::StoreError) -> Self {
        match e {
            store::StoreError::Io(e) => ScriptError::Io(e),
            // 脚本文件 JSON 损坏本质是「解析失败」，归入 Parse 保留可读信息
            store::StoreError::Json(e) => ScriptError::Parse(e.to_string()),
            // v5 Should #6：文件名冲突必须如实传到 UI，不能压平成 IO 错误
            store::StoreError::NameCollision {
                path,
                existing,
                incoming,
            } => ScriptError::Parse(format!(
                "{path} 已存在（现有「{existing}」，待保存「{incoming}」），已中止以免静默覆盖"
            )),
        }
    }
}

/// 解析 .vbs 文件，返回动作序列。
///
/// 编码嗅探与 bat 相同（BOM/UTF-16LE/UTF-8/GBK）：中文 Windows 的 SAP
/// 录制器产出 ANSI/GBK 编码的 .vbs，硬性 UTF-8 读取会以误导性的
/// "invalid UTF-8" 失败。
pub fn parse_vbs_file(path: &Path) -> Result<Vec<ScriptAction>, ScriptError> {
    // read_bat_file 的错误消息已带文件路径，不要再包一层前缀
    let content = crate::bat_parser::read_bat_file(path).map_err(ScriptError::Parse)?;
    // v5 Should #14：跳过记录必须到达使用者（真实 logger 已接入）；
    // 一个动作都没解析出来时返回 Err，不能让残缺/空脚本报「执行成功」。
    let (actions, skipped) = vbs::parse_vbs_with_report(&content);
    for s in &skipped {
        log::warn!("{}: {s}", path.display());
    }
    if actions.is_empty() {
        let detail = if skipped.is_empty() {
            "文件不含任何可识别的脚本动作".to_string()
        } else {
            format!("无法识别的语句：{}", skipped.join("; "))
        };
        return Err(ScriptError::Parse(format!("{}: {detail}", path.display())));
    }
    Ok(actions)
}

/// The authenticated identity shown by SAP GUI must match all three fields.
#[derive(Debug)]
pub(crate) struct SessionIdentity {
    pub system: String,
    pub client: String,
    pub user: String,
}

impl SessionIdentity {
    pub fn validate(&self) -> Result<(), ScriptError> {
        if [&self.system, &self.client, &self.user]
            .iter()
            .any(|value| value.trim().is_empty())
        {
            return Err(ScriptError::Assert(
                "请补齐凭据的 SAP 系统、集团和账号后再执行脚本".into(),
            ));
        }
        Ok(())
    }

    #[cfg(any(windows, test))]
    fn matches(&self, actual: &Self) -> bool {
        self.validate().is_ok()
            && self
                .system
                .trim()
                .eq_ignore_ascii_case(actual.system.trim())
            && self.client.trim() == actual.client.trim()
            && self.user.trim().eq_ignore_ascii_case(actual.user.trim())
    }

    #[cfg(any(windows, test))]
    fn select<'a, T>(
        &self,
        sessions: &'a [T],
        identity: impl Fn(&T) -> &Self,
    ) -> Result<Option<&'a T>, ScriptError> {
        let mut matching = sessions
            .iter()
            .filter(|session| self.matches(identity(session)));
        let first = matching.next();
        if matching.next().is_some() {
            return Err(ScriptError::Assert(
                "存在多个匹配的 SAP 会话，请关闭多余的会话后再执行脚本".into(),
            ));
        }
        Ok(first)
    }

    #[cfg(any(windows, test))]
    fn select_new<'a, T>(
        &self,
        sessions: &'a [T],
        identity: impl Fn(&T) -> &Self,
        was_open: impl Fn(&T) -> bool,
    ) -> Result<Option<&'a T>, ScriptError> {
        Ok(self
            .select(sessions, identity)?
            .filter(|session| !was_open(session)))
    }
}

/// Keep pre-login COM references on this thread so a reused session index cannot
/// be mistaken for a session opened by this login.
pub(crate) struct ScriptSessions {
    #[cfg(windows)]
    tracker: engine::SessionTracker,
}

impl ScriptSessions {
    pub fn capture() -> Result<Self, ScriptError> {
        #[cfg(windows)]
        {
            Ok(Self {
                tracker: engine::SessionTracker::capture()?,
            })
        }
        #[cfg(not(windows))]
        {
            Err(ScriptError::Com("SAP 会话选择仅支持 Windows".into()))
        }
    }

    pub fn run_existing(
        &self,
        target: &SessionIdentity,
        path: &Path,
        log: &RunLog,
    ) -> Result<bool, ScriptError> {
        #[cfg(windows)]
        {
            let Some(session) = target.select(&self.tracker.before, |session| &session.target)?
            else {
                return Ok(false);
            };
            log.note("在唯一匹配系统、集团和账号的已登录会话中执行");
            run_selected(session, target, path, log)?;
            Ok(true)
        }
        #[cfg(not(windows))]
        {
            let _ = (target, path, log);
            Err(ScriptError::Com("SAP 脚本执行仅支持 Windows".into()))
        }
    }

    pub fn run_after_login(
        &self,
        target: &SessionIdentity,
        path: &Path,
        log: &RunLog,
    ) -> Result<(), ScriptError> {
        #[cfg(windows)]
        {
            use std::time::{Duration, Instant};
            let deadline = Instant::now() + Duration::from_secs(30);
            let mut last_scan_error = None;
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(500));
                let sessions = match engine::SessionTracker::scan() {
                    Ok(sessions) => sessions,
                    Err(e) => {
                        last_scan_error = Some(e);
                        continue;
                    }
                };
                if let Some(session) = target.select_new(
                    &sessions,
                    |session| &session.target,
                    |session| self.tracker.was_open(session),
                )? {
                    log.note("在唯一匹配系统、集团和账号的新登录会话中执行");
                    return run_selected(session, target, path, log);
                }
            }
            if let Some(e) = last_scan_error {
                log.note(&format!("读取 SAP 会话信息失败：{e}"));
            }
            Err(ScriptError::Assert(
                "30 秒内未确认新的 SAP 登录会话。请检查 SAP 登录结果，脚本尚未执行".into(),
            ))
        }
        #[cfg(not(windows))]
        {
            let _ = (target, path, log);
            Err(ScriptError::Com("SAP 脚本执行仅支持 Windows".into()))
        }
    }
}

#[cfg(windows)]
fn run_selected(
    session: &engine::LiveSession,
    target: &SessionIdentity,
    path: &Path,
    log: &RunLog,
) -> Result<(), ScriptError> {
    let (actions, delay_ms) = if path
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("vbs"))
    {
        (parse_vbs_file(path)?, DEFAULT_RUN_DELAY_MS)
    } else {
        let script = store::load_script(path)?;
        (script.actions, script.default_delay_ms)
    };
    session.run_script(target, &actions, delay_ms, Some(log))
}

#[cfg(test)]
mod session_tests {
    use super::*;

    fn identity(system: &str, client: &str, user: &str) -> SessionIdentity {
        SessionIdentity {
            system: system.into(),
            client: client.into(),
            user: user.into(),
        }
    }

    #[test]
    fn selects_the_unique_authenticated_session_even_when_it_is_not_first() {
        let target = identity("DEV", "030", "alice");
        let sessions = [
            identity("PRD", "030", "alice"),
            identity("DEV", "100", "alice"),
            identity("DEV", "030", "bob"),
            identity("DEV", "030", ""),
            identity("dev", "030", "ALICE"),
        ];
        let selected = target
            .select(&sessions, |session| session)
            .unwrap()
            .unwrap();
        assert!(std::ptr::eq(selected, &sessions[4]));
    }

    #[test]
    fn refuses_unknown_wrong_and_ambiguous_identities() {
        let target = identity("DEV", "030", "alice");
        let sessions = [identity("DEV", "30", "alice"), identity("DEV", "030", "")];
        assert!(target
            .select(&sessions, |session| session)
            .unwrap()
            .is_none());
        assert!(identity("", "030", "alice").validate().is_err());
        let sessions = [
            identity("DEV", "030", "ALICE"),
            identity("dev", "030", "alice"),
        ];
        assert!(target.select(&sessions, |session| session).is_err());
    }

    #[test]
    fn post_login_requires_a_new_match_and_refuses_ambiguity() {
        let target = identity("DEV", "030", "alice");
        let old = (17, identity("DEV", "030", "alice"));
        let new = (23, identity("DEV", "030", "ALICE"));
        let sessions = [old, new];
        let was_open = |session: &(u32, SessionIdentity)| session.0 == 17;
        assert!(target
            .select_new(&sessions[..1], |session| &session.1, was_open)
            .unwrap()
            .is_none());
        assert!(target
            .select_new(&sessions, |session| &session.1, was_open)
            .is_err());
        assert_eq!(
            target
                .select_new(&sessions[1..], |session| &session.1, was_open)
                .unwrap()
                .unwrap()
                .0,
            23
        );
    }
}
