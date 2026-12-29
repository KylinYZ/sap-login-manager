use super::credentials::{check_login_credential, login_credential};
use crate::commands::{CmdResult, CommandError};
use crate::models::{Credential, SapConnection, StoreData};
use crate::sap_automation::{self, SapLoginParams};
use crate::sap_parser;
use crate::sap_scripting::{RunLog, ScriptError, ScriptSessions, SessionIdentity};
use crate::storage;
use chrono::Utc;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;
use uuid::Uuid;

/// 锁中毒（持锁线程 panic 后）转为命令错误的统一写法
fn poisoned(e: impl std::fmt::Display) -> CommandError {
    CommandError::Other(format!("存储锁不可用: {e}"))
}

/// 直接打开 SAP Logon（不自动登录）
pub fn open_sap_logon(store: &Mutex<StoreData>) -> CmdResult<()> {
    // 只在读取路径时持锁，启动外部进程不持锁
    let custom_path = {
        let s = store.lock().map_err(poisoned)?;
        s.settings.sap_logon_path.clone()
    };
    sap_automation::open_sap_logon(custom_path.as_deref())
        .map_err(|e| CommandError::External(e.to_string()))
}

/// 登录核心：解密参数 → 执行 sapshcut 登录 →（可选）挂载脚本 → 计数落盘。
///
/// 主界面登录（执行挂载脚本）与脚本库「登录并执行」（不执行挂载脚本，
/// 由调用方在登录后定向执行所选脚本）共用本函数。
fn login_core(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_id: String,
    run_attached_script: bool,
) -> CmdResult<()> {
    // 阶段1：持锁取数据并解密后立即释放——SAP 自动化耗时可达秒级~分钟级，
    // 全程持锁会阻塞所有其他命令（与 batch_login 同姿势）
    let (params, attached_script) = {
        let s = store.lock().map_err(poisoned)?;

        let cred = login_credential(&s, &credential_id)?;

        // SNC SSO 模式下无需密码，跳过解密避免空密码解密报错
        let password = if cred.snc_enabled && cred.snc_sso {
            String::new()
        } else {
            storage::decrypt_credential_password(&s, master_password, &cred.encrypted_password)
                .map_err(CommandError::from)?
        };

        let params = SapLoginParams {
            connection_id: cred.connection_id.clone(),
            explicit_route: cred.config_id.is_some(),
            client: cred.client.clone(),
            username: cred.username.clone(),
            password,
            language: cred.language.clone(),
            connection_type: cred.connection_type.clone(),
            system_id: cred.system_id.clone(),
            app_server: cred.app_server.clone(),
            system_number: cred.system_number.clone(),
            message_server: cred.message_server.clone(),
            message_server_port: cred.message_server_port.clone(),
            logon_group: cred.logon_group.clone(),
            saprouter: cred.saprouter.clone(),
            uuid: cred.uuid.clone(),
            snc_enabled: cred.snc_enabled,
            snc_name: cred.snc_name.clone(),
            snc_qop: cred.snc_qop.clone(),
            snc_sso: cred.snc_sso,
            post_login_action: cred.post_login_action.clone(),
            post_login_action_type: cred.post_login_action_type.clone(),
            custom_sap_path: s.settings.sap_logon_path.clone(),
            bound_sap_gui_path: cred.sap_gui_path.clone(),
        };
        let attached_script = run_attached_script
            .then(|| {
                cred.script_path
                    .clone()
                    .map(|path| (path, credential_label(cred)))
            })
            .flatten();
        (params, attached_script)
    };

    // 阶段2：不加锁发起 SAP 登录。
    check_login_credential(store, &credential_id)?;
    launch_login(params, attached_script)?;

    // 阶段3：重新加锁，自增登录次数并更新最后登录时间。
    // 启动请求已经发出，记账失败只写日志，以免用户重试时重复启动。
    let mut guard = match store.lock() {
        Ok(g) => g,
        Err(e) => {
            log::warn!("登录记账跳过（存储锁不可用）: {e}");
            return Ok(());
        }
    };
    if let Some(cred) = guard.credentials.iter_mut().find(|c| c.id == credential_id) {
        cred.login_count += 1;
        cred.last_login_at = Some(Utc::now());
    }
    if let Err(e) = storage::save_store(&guard) {
        log::warn!("登录记账落盘失败（内存已更新）: {e}");
    }

    Ok(())
}

pub fn login_to_sap(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_id: String,
) -> CmdResult<()> {
    login_core(store, master_password, credential_id, true)
}

/// 仅登录，不执行凭据上挂载的自动脚本（脚本库「登录并执行」专用：
/// 避免用户点了脚本 B，却把凭据上挂的脚本 A 也跑一遍）。
pub fn login_to_sap_no_script(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_id: String,
) -> CmdResult<()> {
    login_core(store, master_password, credential_id, false)
}

fn credential_label(cred: &Credential) -> String {
    cred.display_name
        .clone()
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| cred.connection_id.clone())
}

fn script_name(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn script_error(error: ScriptError) -> CommandError {
    CommandError::External(error.to_string())
}

fn login_launch_error(error: sap_automation::SapAutomationError) -> CommandError {
    match error {
        sap_automation::SapAutomationError::NotFound => CommandError::SapGuiNotFound,
        other => CommandError::External(other.to_string()),
    }
}

fn launch_login(
    params: SapLoginParams,
    attached_script: Option<(String, String)>,
) -> CmdResult<()> {
    let Some((script_path, label)) = attached_script else {
        return sap_automation::login_to_sap(&params)
            .map_err(login_launch_error);
    };

    // The baseline and polling must share one COM apartment. Return the launch
    // result to the caller as soon as sapshcut starts and poll on this worker.
    let (attempted, result) = std::sync::mpsc::channel();
    std::thread::Builder::new().spawn(move || {
        let path = Path::new(&script_path);
        let log = RunLog::begin("登录挂载", &label, &script_name(path), &script_path);
        let target = SessionIdentity {
            system: params.system_id.clone(),
            client: params.client.clone(),
            user: params.username.clone(),
        };
        let sessions = target.validate().and_then(|()| ScriptSessions::capture());
        let attempt = sap_automation::login_to_sap(&params);
        drop(params);
        if let Err(e) = attempt {
            let msg = e.to_string();
            let _ = attempted.send(Err(login_launch_error(e)));
            log.finish(&Err(ScriptError::Com(msg)));
            return;
        }
        let _ = attempted.send(Ok(()));
        let result = sessions.and_then(|sessions| sessions.run_after_login(&target, path, &log));
        log.finish(&result);
        if let Err(e) = result {
            log::warn!("登录挂载脚本执行失败（{script_path}）：{e}");
        }
    })?;
    result.recv().map_err(|_| {
        CommandError::External("SAP 启动结果未知，请先检查 SAP 窗口再决定是否重试".into())
    })?
}

/// 脚本库「执行」结果：是否复用了已登录会话（UI 据此提示）。
#[derive(Debug)]
pub struct ScriptRunResult {
    pub used_existing_session: bool,
}

/// Reuse a unique exact match, or log in and wait for a new authenticated session.
pub fn run_script_for_credential(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_id: String,
    script_path: String,
) -> CmdResult<ScriptRunResult> {
    let (target, label) = {
        let s = store.lock().map_err(poisoned)?;
        let cred = login_credential(&s, &credential_id)?;
        let target = SessionIdentity {
            system: cred.system_id.clone(),
            client: cred.client.clone(),
            user: cred.username.clone(),
        };
        (target, credential_label(cred))
    };
    target.validate().map_err(script_error)?;
    let path = Path::new(&script_path);
    let log = RunLog::begin("脚本库执行", &label, &script_name(path), &script_path);
    let result = (|| {
        let sessions = ScriptSessions::capture().map_err(script_error)?;
        check_login_credential(store, &credential_id)?;
        if sessions
            .run_existing(&target, path, &log)
            .map_err(script_error)?
        {
            return Ok(ScriptRunResult {
                used_existing_session: true,
            });
        }
        log.note("未找到匹配会话，发起登录并等待新的已登录会话");
        login_to_sap_no_script(store, master_password, credential_id.clone())?;
        check_login_credential(store, &credential_id)?;
        sessions
            .run_after_login(&target, path, &log)
            .map_err(script_error)?;
        Ok(ScriptRunResult {
            used_existing_session: false,
        })
    })();
    log.finish(
        &result
            .as_ref()
            .map(|_| ())
            .map_err(|e: &CommandError| ScriptError::Com(e.to_string())),
    );
    result
}

pub fn get_sap_connections() -> CmdResult<Vec<SapConnection>> {
    let (conns, errors) = sap_parser::get_all_sap_connections_with_errors();
    if conns.is_empty() && !errors.is_empty() {
        return Err(CommandError::External(errors.join("; ")));
    }
    Ok(conns)
}

/// v5 Should #8：把「部分 Landscape 文件解析失败」一并返回给 UI。
/// 旧行为只要有一个文件成功就丢弃全部错误，用户看到「导入成功」却少了一批连接。
pub fn get_sap_connections_with_errors() -> CmdResult<(Vec<SapConnection>, Vec<String>)> {
    Ok(sap_parser::get_all_sap_connections_with_errors())
}

/// Convert a discovered service to a credential-free draft.
pub fn landscape_draft(conn: &SapConnection) -> Credential {
    Credential {
        connection_id: conn.name.clone(),
        client: conn.client.clone().unwrap_or_default(),
        language: conn.language.clone().unwrap_or_else(|| "ZH".into()),
        connection_type: conn
            .connection_type
            .clone()
            .unwrap_or_else(|| "direct".into()),
        system_id: conn.system_id.clone().unwrap_or_default(),
        app_server: conn.server.clone().unwrap_or_default(),
        system_number: conn.system_number.clone().unwrap_or_default(),
        message_server: conn.message_server.clone().unwrap_or_default(),
        message_server_port: conn.message_server_port.clone().unwrap_or_default(),
        logon_group: conn
            .logon_group
            .clone()
            .or_else(|| conn.group.clone())
            .unwrap_or_default(),
        saprouter: conn.saprouter.clone().unwrap_or_default(),
        description: conn.description.clone().unwrap_or_default(),
        display_name: Some(conn.name.clone()),
        uuid: conn.uuid.clone().unwrap_or_default(),
        snc_enabled: conn
            .sncop
            .as_deref()
            .is_some_and(|s| s != "-1" && !s.is_empty()),
        snc_name: conn.snc_name.clone().unwrap_or_default(),
        snc_qop: conn.sncop.clone().filter(|s| s != "-1").unwrap_or_default(),
        created_at: Utc::now(),
        updated_at: Utc::now(),
        ..Default::default()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct LandscapeEndpoint {
    sid: String,
    target: LandscapeTarget,
    router: String,
    snc_name: String,
    snc_qop: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum LandscapeTarget {
    Direct {
        host: String,
        instance: String,
    },
    LoadBalancing {
        host: String,
        port: String,
        group: String,
    },
}

impl From<&Credential> for LandscapeEndpoint {
    fn from(credential: &Credential) -> Self {
        let target = if credential.connection_type == "load_balancing" {
            LandscapeTarget::LoadBalancing {
                host: credential.message_server.trim().to_ascii_lowercase(),
                port: credential.message_server_port.trim().to_owned(),
                group: credential.logon_group.trim().to_owned(),
            }
        } else {
            LandscapeTarget::Direct {
                host: credential.app_server.trim().to_ascii_lowercase(),
                instance: credential.system_number.trim().to_owned(),
            }
        };
        Self {
            sid: credential.system_id.trim().to_ascii_uppercase(),
            target,
            router: credential.saprouter.trim().to_owned(),
            snc_name: credential.snc_name.trim().to_owned(),
            snc_qop: credential.snc_enabled.then(|| credential.snc_qop.clone()),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LandscapeRowKey {
    uuid: String,
    target: LandscapeEndpoint,
    client: String,
    unresolved_reference: bool,
}

pub fn landscape_row_key(conn: &SapConnection) -> LandscapeRowKey {
    let draft = landscape_draft(conn);
    LandscapeRowKey {
        uuid: draft.uuid.trim().to_ascii_lowercase(),
        target: LandscapeEndpoint::from(&draft),
        client: draft.client,
        unresolved_reference: conn.unresolved_reference,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LandscapeStatus {
    New,
    Existing,
    Conflict { saved_target: String },
    SourceConflict,
    Incomplete,
}

pub fn landscape_target_summary(connection: &Credential) -> String {
    if connection.connection_type == "load_balancing" {
        format!(
            "{}:{} · {}",
            connection.message_server, connection.message_server_port, connection.logon_group
        )
    } else {
        format!("{} · {}", connection.app_server, connection.system_number)
    }
}

pub(super) fn validate_landscape_draft(draft: &Credential, saved: &[Credential]) -> CmdResult<()> {
    let target = LandscapeEndpoint::from(draft);
    if saved.iter().any(|entry| {
        let either_missing_uuid = draft.uuid.is_empty() || entry.uuid.is_empty();
        let same_uuid = !draft.uuid.is_empty() && draft.uuid.eq_ignore_ascii_case(&entry.uuid);
        same_uuid
            || (either_missing_uuid
                && target == LandscapeEndpoint::from(entry)
                && (draft.client.is_empty() || draft.client == entry.client))
    }) {
        return Err(CommandError::InvalidInput(
            "该 SAP Logon 连接已添加或目标有冲突。请返回列表核对已保存的连接。".into(),
        ));
    }
    Ok(())
}

pub fn landscape_status(conn: &SapConnection, credentials: &[Credential]) -> LandscapeStatus {
    let draft = landscape_draft(conn);
    let target = LandscapeEndpoint::from(&draft);
    let mut existing = false;
    for saved in credentials {
        let same_target = LandscapeEndpoint::from(saved) == target;
        let same_uuid = !draft.uuid.is_empty() && draft.uuid.eq_ignore_ascii_case(&saved.uuid);
        let same_client = draft.client.is_empty() || draft.client == saved.client;
        if same_uuid && (!same_target || !same_client) {
            return LandscapeStatus::Conflict {
                saved_target: landscape_target_summary(saved),
            };
        }
        existing |= same_target
            && same_client
            && (same_uuid || draft.uuid.is_empty() || saved.uuid.is_empty());
    }
    if existing {
        return LandscapeStatus::Existing;
    }
    new_landscape_status(&target, &draft.client, conn.unresolved_reference)
}

fn new_landscape_status(
    target: &LandscapeEndpoint,
    client: &str,
    unresolved_reference: bool,
) -> LandscapeStatus {
    let has_target = match &target.target {
        LandscapeTarget::Direct { host, instance } => {
            !host.is_empty() && instance.len() == 2 && instance.bytes().all(|b| b.is_ascii_digit())
        }
        LandscapeTarget::LoadBalancing { host, group, .. } => !host.is_empty() && !group.is_empty(),
    };
    let valid_client = client.is_empty()
        || (client.len() == 3 && client.bytes().all(|b| b.is_ascii_digit()));
    if has_target && valid_client && !unresolved_reference {
        LandscapeStatus::New
    } else {
        LandscapeStatus::Incomplete
    }
}

pub fn landscape_preview(
    connections: &[SapConnection],
    credentials: &[Credential],
) -> HashMap<LandscapeRowKey, LandscapeStatus> {
    let mut by_uuid: HashMap<String, Vec<(&Credential, LandscapeEndpoint)>> = HashMap::new();
    let mut clients_by_target: HashMap<LandscapeEndpoint, HashSet<&str>> = HashMap::new();
    let mut clients_without_uuid: HashMap<LandscapeEndpoint, HashSet<&str>> = HashMap::new();
    for saved in credentials {
        let target = LandscapeEndpoint::from(saved);
        clients_by_target
            .entry(target.clone())
            .or_default()
            .insert(&saved.client);
        if saved.uuid.is_empty() {
            clients_without_uuid.entry(target).or_default().insert(&saved.client);
        } else {
            by_uuid.entry(saved.uuid.to_ascii_lowercase()).or_default().push((saved, target));
        }
    }

    let keys: Vec<_> = connections.iter().map(landscape_row_key).collect();
    let mut identities: HashMap<&str, &LandscapeRowKey> = HashMap::new();
    let mut conflicts = HashSet::new();
    for key in &keys {
        if !key.uuid.is_empty()
            && identities
                .insert(&key.uuid, key)
                .is_some_and(|first| first != key)
        {
            conflicts.insert(key.uuid.as_str());
        }
    }
    connections.iter().zip(&keys)
        .map(|(connection, key)| {
            let status = if conflicts.contains(key.uuid.as_str()) {
                LandscapeStatus::SourceConflict
            } else {
                // Only source conflict detection trims UUID whitespace. Saved matches retain it.
                let uuid = connection.uuid.as_deref().unwrap_or_default();
                let same_uuid = (!uuid.is_empty())
                    .then(|| by_uuid.get(&uuid.to_ascii_lowercase()))
                    .flatten();
                let conflict = same_uuid.and_then(|entries| {
                    entries.iter().find(|(saved, target)| {
                        target != &key.target || (!key.client.is_empty() && key.client != saved.client)
                    })
                });
                let candidates = if uuid.is_empty() { &clients_by_target } else { &clients_without_uuid };
                if let Some((saved, _)) = conflict {
                    LandscapeStatus::Conflict { saved_target: landscape_target_summary(saved) }
                } else if same_uuid.is_some() || candidates.get(&key.target).is_some_and(|clients| {
                    key.client.is_empty() || clients.contains(key.client.as_str())
                }) {
                    LandscapeStatus::Existing
                } else {
                    new_landscape_status(&key.target, &key.client, key.unresolved_reference)
                }
            };
            (key.clone(), status)
        })
        .collect()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LandscapeImportResult {
    pub added: usize,
    pub skipped: usize,
}

/// 将选中的 SAP 连接导入为凭据（按 Workspace 创建自建分组）
pub fn import_sap_connections(
    store: &Mutex<StoreData>,
    connections: Vec<SapConnection>,
) -> CmdResult<LandscapeImportResult> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交，避免内存/磁盘分叉

    let default_group_id =
        storage::get_default_group_id(&s).ok_or_else(|| CommandError::NotFound {
            entity: "默认分组",
            id: "group-default".to_string(),
        })?;

    let mut result = LandscapeImportResult::default();
    let now = Utc::now();

    // 按 workspace_name 缓存已创建的分组 ID
    let mut group_cache: std::collections::HashMap<String, String> =
        std::collections::HashMap::new();

    for conn in connections {
        match landscape_status(&conn, &s.credentials) {
            LandscapeStatus::New => {}
            LandscapeStatus::Existing => {
                result.skipped += 1;
                continue;
            }
            LandscapeStatus::Conflict { .. }
            | LandscapeStatus::SourceConflict
            | LandscapeStatus::Incomplete => {
                return Err(CommandError::External(
                    "所选连接的目标已变化或信息不完整，请重新读取并核对。".into(),
                ));
            }
        }

        // 确定目标分组：有 workspace_name 则创建/复用自建分组，否则用默认分组
        let group_id = if let Some(ws_name) = &conn.workspace_name {
            if ws_name.is_empty() || ws_name == "未分组" {
                default_group_id.clone()
            } else {
                // 查找缓存
                if let Some(gid) = group_cache.get(ws_name) {
                    gid.clone()
                } else {
                    // 复用活动分组。只有已归档的同名分组时，导入到内置默认分组。
                    let existing = s
                        .groups
                        .iter()
                        .filter(|g| g.group_name == *ws_name && !g.is_system && !g.is_default)
                        .min_by_key(|g| g.is_archived());
                    let gid = if let Some(group) = existing {
                        if group.is_archived() {
                            default_group_id.clone()
                        } else {
                            group.id.clone()
                        }
                    } else {
                        // 创建新分组
                        let new_group = crate::models::Group {
                            id: Uuid::new_v4().to_string(),
                            group_name: ws_name.clone(),
                            entries: Vec::new(),
                            is_system: false,
                            is_default: false,
                            archived: false,
                            created_at: now,
                            updated_at: now,
                        };
                        let new_id = new_group.id.clone();
                        s.groups.push(new_group);
                        new_id
                    };
                    group_cache.insert(ws_name.clone(), gid.clone());
                    gid
                }
            }
        } else {
            default_group_id.clone()
        };

        let mut cred = landscape_draft(&conn);
        cred.id = Uuid::new_v4().to_string();
        cred.group_id = Some(group_id.clone());

        // 将凭据 ID 加入目标分组
        storage::add_credential_to_group(&mut s, &cred.id, &group_id)
            .map_err(CommandError::from)?;

        s.credentials.push(cred);
        result.added += 1;
    }

    if result.added > 0 {
        storage::save_store(&s)?;
        *guard = s; // 持久化成功，提交内存
    }

    Ok(result)
}

#[cfg(test)]
mod discovery_import_tests {
    use super::*;

    fn connection(uuid: &str, host: &str, client: Option<&str>) -> SapConnection {
        serde_json::from_value(serde_json::json!({
            "name": "同名示例系统", "uuid": uuid, "server": host,
            "connection_type": "direct", "system_id": "DEV", "system_number": "00",
            "client": client,
        }))
        .unwrap()
    }

    #[test]
    fn draft_keeps_client_padding_and_never_reuses_credentials() {
        let conn = connection("one", "one.example.invalid", Some("000"));
        let draft = landscape_draft(&conn);
        assert_eq!(draft.client, "000");
        assert_eq!(draft.language, "ZH");
        assert!(draft.username.is_empty());
        assert!(draft.password.is_empty());
        assert!(draft.encrypted_password.is_empty());
        assert!(
            landscape_draft(&connection("one", "one.example.invalid", None))
                .client
                .is_empty()
        );
    }

    #[test]
    fn matches_uuid_and_endpoint_without_merging_same_name_or_sid() {
        let conn = connection("one", "one.example.invalid", Some("030"));
        let saved = landscape_draft(&conn);
        assert_eq!(
            landscape_status(&conn, &[saved.clone()]),
            LandscapeStatus::Existing
        );
        let distinct = connection("two", "one.example.invalid", Some("030"));
        assert_eq!(
            landscape_status(&distinct, &[saved.clone()]),
            LandscapeStatus::New
        );
        let moved = connection("one", "two.example.invalid", Some("030"));
        assert!(matches!(
            landscape_status(&moved, &[saved.clone()]),
            LandscapeStatus::Conflict { .. }
        ));
        let legacy = connection("", "one.example.invalid", Some("030"));
        assert_eq!(
            landscape_status(&legacy, &[saved.clone()]),
            LandscapeStatus::Existing
        );
        let other_client = connection("one", "one.example.invalid", Some("000"));
        assert!(matches!(
            landscape_status(&other_client, &[saved]),
            LandscapeStatus::Conflict { .. }
        ));
    }

    #[test]
    fn indexed_preview_preserves_legacy_matching_and_conflict_priority() {
        let saved = [
            landscape_draft(&connection("LEGACY", "one.example.invalid", Some("030"))),
            landscape_draft(&connection("legacy", "two.example.invalid", Some("000"))),
            landscape_draft(&connection("", "one.example.invalid", Some("030"))),
            landscape_draft(&connection(" padded ", "three.example.invalid", None)),
        ];
        let variants = [
            connection("legacy", "one.example.invalid", Some("030")),
            connection("legacy", "two.example.invalid", None),
            connection("", "one.example.invalid", None),
            connection("", "one.example.invalid", Some("000")),
            connection("new", "one.example.invalid", Some("030")),
            connection("padded", "three.example.invalid", None),
            connection(" padded ", "three.example.invalid", None),
        ];
        for conn in &variants {
            let preview = landscape_preview(std::slice::from_ref(conn), &saved);
            assert_eq!(preview[&landscape_row_key(conn)], landscape_status(conn, &saved));
        }
        let preview = landscape_preview(&variants[..2], &saved);
        for conn in &variants[..2] {
            assert_eq!(preview[&landscape_row_key(conn)], LandscapeStatus::SourceConflict);
        }
    }

    #[test]
    fn conflict_at_commit_leaves_previous_working_changes_unapplied() {
        let existing = connection("one", "one.example.invalid", None);
        let mut store = storage::create_empty_store();
        store.credentials.push(landscape_draft(&existing));
        let old_groups = store.groups.len();
        let store = Mutex::new(store);
        let first = connection("two", "two.example.invalid", None);
        let conflict = connection("one", "different.example.invalid", None);
        assert!(import_sap_connections(&store, vec![first, conflict]).is_err());
        let saved = store.lock().unwrap();
        assert_eq!(saved.credentials.len(), 1);
        assert_eq!(saved.groups.len(), old_groups);
        assert_eq!(saved.credentials[0].app_server, "one.example.invalid");
    }
}
