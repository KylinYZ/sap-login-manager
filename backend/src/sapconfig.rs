//! Portable connection settings. This file format has an explicit allowlist.
use crate::{
    commands::{CmdResult, CommandError},
    models::{Credential, StoreData},
    storage,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{File, OpenOptions},
    io::{Read, Write},
    path::Path,
    sync::Mutex,
};
use uuid::Uuid;

#[cfg(windows)]
use crate::https;

const VERSION: u32 = 1;
const MAX_BYTES: usize = 1024 * 1024;
const MAX_CONNECTIONS: usize = 250;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConfigFile {
    format_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sap_gui_download_url: Option<String>,
    connections: Vec<Connection>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum ConnectionType {
    Direct,
    LoadBalancing,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub system_id: String,
    connection_type: ConnectionType,
    #[serde(skip_serializing_if = "Option::is_none")]
    app_server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_server: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    message_server_port: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    logon_group: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub client: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    language: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gui_version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    saprouter: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    snc: Option<Snc>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Snc {
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    protection_level: Option<String>,
}

fn invalid(reason: impl Into<String>) -> CommandError {
    CommandError::InvalidInput(reason.into())
}

fn valid_text(text: &str, max: usize) -> bool {
    !text.is_empty()
        && text.len() <= max
        && text.trim() == text
        && !text.chars().any(char::is_control)
}

fn host(text: &str) -> bool {
    valid_text(text, 253)
        && (text
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok()
            || text
                .as_bytes()
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(c)))
}

fn digits(text: &str, count: usize) -> bool {
    text.len() == count && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn port(number: &str) -> bool {
    number.parse::<u16>().is_ok_and(|value| value > 0)
}

fn safe_router(text: &str) -> bool {
    if !valid_text(text, 768) || !text.starts_with('/') {
        return false;
    }
    let parts = text[1..]
        .strip_suffix('/')
        .unwrap_or(&text[1..])
        .split('/')
        .collect::<Vec<_>>();
    if parts.len() < 2 || parts.len() % 2 != 0 || !parts[0].eq_ignore_ascii_case("H") {
        return false;
    }
    // Only host and service segments are allowed. Password-bearing route segments cannot be shared.
    parts.chunks_exact(2).all(|pair| {
        if pair[0].eq_ignore_ascii_case("H") {
            host(pair[1])
        } else if pair[0].eq_ignore_ascii_case("S") {
            port(pair[1])
                || (valid_text(pair[1], 64)
                    && pair[1]
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-'))
        } else {
            false
        }
    })
}

fn version_preference(value: &str) -> bool {
    value == "auto"
        || value.split_once('.').is_some_and(|(major, minor)| {
            major.len() <= 2 && major.parse::<u8>().is_ok_and(|v| v > 0) && digits(minor, 2)
        })
}

impl Connection {
    fn validate(&self, row: usize) -> CmdResult<()> {
        let fail = |field: &str| invalid(format!("第 {row} 条连接的 {field} 缺失或格式无效。"));
        if !valid_text(&self.id, 128)
            || !self
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        {
            return Err(fail("id"));
        }
        if !valid_text(&self.name, 240) {
            return Err(fail("name"));
        }
        if !valid_text(&self.system_id, 3)
            || !self.system_id.bytes().all(|c| c.is_ascii_alphanumeric())
        {
            return Err(fail("systemId"));
        }
        if self
            .client
            .as_deref()
            .is_some_and(|value| !digits(value, 3))
        {
            return Err(fail("client"));
        }
        if self.language.as_deref().is_some_and(|value| {
            value.len() != 2 || !value.bytes().all(|c| c.is_ascii_alphabetic())
        }) {
            return Err(fail("language"));
        }
        if self.environment.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "production" | "test" | "development" | "configuration"
            )
        }) {
            return Err(fail("environment"));
        }
        if self
            .gui_version
            .as_deref()
            .is_some_and(|value| !version_preference(value))
        {
            return Err(fail("guiVersion"));
        }
        if self
            .saprouter
            .as_deref()
            .is_some_and(|value| !safe_router(value))
        {
            return Err(invalid(format!(
                "第 {row} 条连接的 SAP Router 仅允许主机和服务段。请移除路由密码或其他段。"
            )));
        }
        if self.snc.as_ref().is_some_and(|value| {
            !valid_text(&value.name, 512)
                || value
                    .protection_level
                    .as_deref()
                    .is_some_and(|qop| !matches!(qop, "1" | "2" | "3" | "8" | "9"))
        }) {
            return Err(fail("snc"));
        }
        match self.connection_type {
            ConnectionType::Direct => {
                if !self.app_server.as_deref().is_some_and(host) {
                    return Err(fail("appServer"));
                }
                if !self
                    .system_number
                    .as_deref()
                    .is_some_and(|value| digits(value, 2))
                {
                    return Err(fail("systemNumber"));
                }
                if self.message_server.is_some()
                    || self.message_server_port.is_some()
                    || self.logon_group.is_some()
                {
                    return Err(fail("connectionType"));
                }
            }
            ConnectionType::LoadBalancing => {
                if !self.message_server.as_deref().is_some_and(host) {
                    return Err(fail("messageServer"));
                }
                if self
                    .message_server_port
                    .as_deref()
                    .is_some_and(|value| !port(value))
                {
                    return Err(fail("messageServerPort"));
                }
                if !self
                    .logon_group
                    .as_deref()
                    .is_some_and(|value| valid_text(value, 64) && !value.contains('/'))
                {
                    return Err(fail("logonGroup"));
                }
                if self.app_server.is_some() || self.system_number.is_some() {
                    return Err(fail("connectionType"));
                }
            }
        }
        Ok(())
    }

    pub fn target_summary(&self) -> String {
        crate::commands::sap::landscape_target_summary(&self.draft())
    }

    pub fn router_summary(&self) -> &str {
        match self.saprouter.as_deref() {
            Some(route) if safe_router(route) => route,
            Some(_) => "***",
            None => "—",
        }
    }

    fn draft(&self) -> Credential {
        Credential {
            config_id: Some(self.id.clone()),
            connection_id: self.name.clone(),
            display_name: Some(self.name.clone()),
            system_id: self.system_id.to_ascii_uppercase(),
            client: self.client.clone().unwrap_or_default(),
            language: self
                .language
                .as_deref()
                .unwrap_or("ZH")
                .to_ascii_uppercase(),
            environment: self.environment.clone().unwrap_or_default(),
            connection_type: match self.connection_type {
                ConnectionType::Direct => "direct",
                ConnectionType::LoadBalancing => "load_balancing",
            }
            .into(),
            app_server: self.app_server.clone().unwrap_or_default(),
            system_number: self.system_number.clone().unwrap_or_default(),
            message_server: self.message_server.clone().unwrap_or_default(),
            message_server_port: self.message_server_port.clone().unwrap_or_default(),
            logon_group: self.logon_group.clone().unwrap_or_default(),
            saprouter: self.saprouter.clone().unwrap_or_default(),
            snc_enabled: self.snc.is_some(),
            snc_name: self
                .snc
                .as_ref()
                .map(|snc| snc.name.clone())
                .unwrap_or_default(),
            snc_qop: self
                .snc
                .as_ref()
                .and_then(|snc| snc.protection_level.clone())
                .unwrap_or_default(),
            ..Default::default()
        }
    }
}

fn value(text: &str) -> Option<String> {
    (!text.trim().is_empty()).then(|| text.trim().to_owned())
}

fn portable_id(credential: &Credential) -> &str {
    credential.config_id.as_deref().unwrap_or(&credential.id)
}

fn from_credential(credential: &Credential) -> Connection {
    let lb = credential.connection_type == "load_balancing";
    Connection {
        id: portable_id(credential).to_owned(),
        name: credential
            .display_name
            .as_deref()
            .and_then(value)
            .unwrap_or_else(|| credential.connection_id.trim().to_owned()),
        system_id: credential.system_id.trim().to_ascii_uppercase(),
        connection_type: if lb {
            ConnectionType::LoadBalancing
        } else {
            ConnectionType::Direct
        },
        app_server: if lb {
            None
        } else {
            value(&credential.app_server)
        },
        system_number: if lb {
            None
        } else {
            value(&credential.system_number)
        },
        message_server: if lb {
            value(&credential.message_server)
        } else {
            None
        },
        message_server_port: if lb {
            value(&credential.message_server_port)
        } else {
            None
        },
        logon_group: if lb {
            value(&credential.logon_group)
        } else {
            None
        },
        client: value(&credential.client),
        language: value(&credential.language),
        environment: value(&credential.environment),
        gui_version: Some("auto".into()),
        saprouter: value(&credential.saprouter),
        snc: credential.snc_enabled.then(|| Snc {
            name: credential.snc_name.trim().into(),
            protection_level: value(&credential.snc_qop),
        }),
    }
}

impl ConfigFile {
    #[cfg(windows)]
    pub fn sap_gui_download_url(&self) -> Option<&str> {
        self.sap_gui_download_url.as_deref()
    }

    pub fn connections(&self) -> &[Connection] {
        &self.connections
    }

    fn validate(&self) -> CmdResult<()> {
        if self.format_version != VERSION {
            return Err(invalid(format!(
                "不支持连接配置版本 {}。请升级登录管理器后再试。",
                self.format_version
            )));
        }
        if self.connections.is_empty() || self.connections.len() > MAX_CONNECTIONS {
            return Err(invalid(format!(
                "连接配置须包含 1–{MAX_CONNECTIONS} 条连接。"
            )));
        }
        #[cfg(windows)]
        if let Some(url) = &self.sap_gui_download_url {
            crate::sap_gui_download::Package::parse(url)?;
        }
        let mut ids = HashSet::new();
        for (index, connection) in self.connections.iter().enumerate() {
            let row = index + 1;
            connection.validate(row)?;
            if !ids.insert(connection.id.to_ascii_lowercase()) {
                return Err(invalid(format!(
                    "第 {row} 条连接的 ID 与文件内另一条连接重复。"
                )));
            }
        }
        Ok(())
    }

    fn decode(bytes: &[u8]) -> CmdResult<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(invalid("连接配置超过 1 MiB。"));
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Version {
            format_version: u32,
        }
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
        let diagnostic = |e: serde_json::Error| {
            // serde may quote attacker-controlled fields or values in the error. Report only the position.
            invalid(format!(
                "连接配置格式无效。请检查第 {} 行、第 {} 列是否符合 .sapconfig v1。",
                e.line(),
                e.column()
            ))
        };
        let version = serde_json::from_slice::<Version>(bytes)
            .map_err(diagnostic)?
            .format_version;
        if version != VERSION {
            return Err(invalid(format!(
                "不支持连接配置版本 {version}。请升级登录管理器后再试。"
            )));
        }
        let parsed: Self = serde_json::from_slice(bytes).map_err(diagnostic)?;
        parsed.validate()?;
        Ok(parsed)
    }
}

fn is_config_path(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("sapconfig"))
}

pub fn read(path: &Path) -> CmdResult<ConfigFile> {
    if !is_config_path(path) {
        return Err(invalid("请选择扩展名为 .sapconfig 的连接配置文件。"));
    }
    let file = File::open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid("请选择普通连接配置文件。"));
    }
    let mut bytes = zeroize::Zeroizing::new(Vec::new());
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    ConfigFile::decode(&bytes)
}

#[cfg(windows)]
pub fn normalize_url(input: &str) -> CmdResult<String> {
    Ok(parse_subscription_url(input)?.into())
}

#[cfg(windows)]
fn parse_subscription_url(input: &str) -> CmdResult<url::Url> {
    https::parse_url(input)
        .ok_or_else(|| invalid("请输入完整的 HTTPS 连接清单地址。地址中不能包含账号、密码或锚点。"))
}

#[cfg(windows)]
pub fn fetch(url: &str) -> CmdResult<ConfigFile> {
    ConfigFile::decode(&https::download(&parse_subscription_url(url)?, MAX_BYTES)?)
}

pub fn export_data(store: &Mutex<StoreData>, ids: &[String]) -> CmdResult<ConfigFile> {
    let store = store.lock().map_err(|_| invalid("本地连接库暂不可用。"))?;
    let mut connections = Vec::with_capacity(ids.len());
    let mut confirmed = HashSet::new();
    for id in ids {
        if !confirmed.insert(id) {
            continue;
        }
        let saved = store
            .credentials
            .iter()
            .find(|entry| &entry.id == id)
            .ok_or_else(|| invalid("所选连接已不存在，请重新选择。"))?;
        connections.push(from_credential(saved));
    }
    let bundle = ConfigFile {
        format_version: VERSION,
        sap_gui_download_url: None,
        connections,
    };
    bundle.validate()?;
    Ok(bundle)
}

pub fn write_new(path: &Path, bundle: &ConfigFile) -> CmdResult<()> {
    if !is_config_path(path) {
        return Err(invalid("文件名须以 .sapconfig 结尾。"));
    }
    bundle.validate()?;
    let data = serde_json::to_vec_pretty(bundle)?;
    if data.len() > MAX_BYTES {
        return Err(invalid("连接配置超过 1 MiB。"));
    }
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = parent.join(format!(".sapconfig-{}.tmp", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)?;
    let written = file.write_all(&data).and_then(|()| file.sync_all());
    drop(file);
    let result = written.and_then(|()| publish_new(&temporary, path));
    let _ = std::fs::remove_file(&temporary);
    result.map_err(|error| {
        if error.kind() == std::io::ErrorKind::AlreadyExists {
            invalid("该文件已存在。请另选文件名以保留原文件。")
        } else {
            error.into()
        }
    })
}

#[cfg(windows)]
pub(crate) fn publish_new(source: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{MoveFileExW, MOVEFILE_WRITE_THROUGH};

    let source: Vec<u16> = source.as_os_str().encode_wide().chain([0]).collect();
    let dest: Vec<u16> = dest.as_os_str().encode_wide().chain([0]).collect();
    // Both buffers are NUL terminated. Without REPLACE_EXISTING the move preserves an existing destination.
    if unsafe { MoveFileExW(source.as_ptr(), dest.as_ptr(), MOVEFILE_WRITE_THROUGH) } == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(windows))]
fn publish_new(source: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::hard_link(source, dest)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    New,
    Identical,
    Update {
        local_id: String,
        previous_name: String,
    },
    RouteUpdate {
        local_id: String,
        previous: Box<Connection>,
    },
    Conflict {
        previous_target: String,
    },
}

impl Status {
    pub fn can_apply(&self) -> bool {
        matches!(
            self,
            Self::New | Self::Update { .. } | Self::RouteUpdate { .. }
        )
    }

    pub fn has_pending_update(&self) -> bool {
        !matches!(self, Self::Identical)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewRow {
    pub connection: Connection,
    pub status: Status,
    pub gui_path: Option<String>,
}

fn same_target(a: &Credential, b: &Credential) -> bool {
    a.system_id.eq_ignore_ascii_case(&b.system_id)
        && a.connection_type == b.connection_type
        && a.app_server.eq_ignore_ascii_case(&b.app_server)
        && a.system_number == b.system_number
        && a.message_server.eq_ignore_ascii_case(&b.message_server)
        && a.message_server_port == b.message_server_port
        && a.logon_group == b.logon_group
        && a.saprouter == b.saprouter
        && a.snc_enabled == b.snc_enabled
        && (!a.snc_enabled || (a.snc_name == b.snc_name && a.snc_qop == b.snc_qop))
}

fn classify(connection: &Connection, saved: &[Credential]) -> Status {
    let draft = connection.draft();
    let mut exact_matches = saved
        .iter()
        .filter(|entry| portable_id(entry).eq_ignore_ascii_case(&connection.id));
    let exact = exact_matches.next();
    if let Some(local) = exact {
        if exact_matches.next().is_some()
            || !same_target(local, &draft)
            || connection
                .client
                .as_ref()
                .is_some_and(|client| !local.client.is_empty() && local.client != *client)
        {
            return Status::Conflict {
                previous_target: crate::commands::sap::landscape_target_summary(local),
            };
        }
        let current = from_credential(local);
        if current.name != connection.name {
            return Status::Update {
                local_id: local.id.clone(),
                previous_name: current.name,
            };
        }
        return Status::Identical;
    }
    if saved.iter().any(|entry| {
        same_target(entry, &draft)
            && (draft.client.is_empty() || entry.client.is_empty() || entry.client == draft.client)
    }) {
        Status::Identical
    } else {
        Status::New
    }
}

pub fn preview(
    store: &Mutex<StoreData>,
    file: &ConfigFile,
    installations: &HashMap<String, String>,
) -> CmdResult<Vec<PreviewRow>> {
    preview_inner(store, file, installations, None)
}

pub fn preview_subscription(
    store: &Mutex<StoreData>,
    file: &ConfigFile,
    url: &str,
) -> CmdResult<Vec<PreviewRow>> {
    preview_inner(store, file, &HashMap::new(), Some(url))
}

fn verify_subscription(store: &StoreData, url: Option<&str>) -> CmdResult<()> {
    if url.is_some_and(|url| store.settings.connection_config_url.as_deref() != Some(url)) {
        return Err(invalid("订阅地址已变化。请重新检查连接更新。"));
    }
    Ok(())
}

fn classify_subscription(connection: &Connection, saved: &[Credential]) -> Status {
    let status = classify(connection, saved);
    let mut matches = saved
        .iter()
        .filter(|entry| portable_id(entry).eq_ignore_ascii_case(&connection.id));
    let Some(current) = matches.next() else {
        return status;
    };
    if matches.next().is_some() {
        return status;
    }
    let previous = from_credential(current);
    // A different SID or SNC identity/policy needs a separate connection review.
    if !current
        .system_id
        .eq_ignore_ascii_case(&connection.system_id)
        || previous.snc != connection.snc
    {
        return status;
    }
    if !matches!(status, Status::Conflict { .. })
        && !connection
            .client
            .as_ref()
            .is_some_and(|client| client != &current.client)
    {
        // A subscription manages connection parameters; local names are personal.
        return Status::Identical;
    }
    // Do not turn a managed update into a duplicate of another saved connection.
    let mut target = connection.draft();
    if connection.client.is_none() {
        target.client.clone_from(&current.client);
    }
    if saved.iter().any(|entry| {
        entry.id != current.id
            && same_target(entry, &target)
            && (entry.client.is_empty() || entry.client == target.client)
    }) {
        return Status::Conflict {
            previous_target: previous.target_summary(),
        };
    }
    Status::RouteUpdate {
        local_id: current.id.clone(),
        previous: Box::new(previous),
    }
}

fn preview_inner(
    store: &Mutex<StoreData>,
    file: &ConfigFile,
    installations: &HashMap<String, String>,
    subscription_url: Option<&str>,
) -> CmdResult<Vec<PreviewRow>> {
    let store = store.lock().map_err(|_| invalid("本地连接库暂不可用。"))?;
    verify_subscription(&store, subscription_url)?;
    let mut pending: Vec<Credential> = Vec::new();
    Ok(file
        .connections
        .iter()
        .map(|connection| {
            let mut status = if subscription_url.is_some() {
                classify_subscription(connection, &store.credentials)
            } else {
                classify(connection, &store.credentials)
            };
            if status == Status::New && connection.client.is_some() {
                let draft = connection.draft();
                if pending
                    .iter()
                    .any(|other| same_target(other, &draft) && other.client == draft.client)
                {
                    status = Status::Identical;
                } else {
                    pending.push(draft);
                }
            }
            PreviewRow {
                connection: connection.clone(),
                status,
                gui_path: connection
                    .gui_version
                    .as_deref()
                    .and_then(|version| installations.get(version).cloned()),
            }
        })
        .collect())
}

#[derive(Default)]
pub struct ImportOutcome {
    pub added: usize,
    pub updated: usize,
}

pub fn apply(store: &Mutex<StoreData>, selected: &[PreviewRow]) -> CmdResult<ImportOutcome> {
    apply_inner(store, selected, None)
}

pub fn apply_subscription(
    store: &Mutex<StoreData>,
    selected: &[PreviewRow],
    url: &str,
) -> CmdResult<ImportOutcome> {
    apply_inner(store, selected, Some(url))
}

fn apply_inner(
    store: &Mutex<StoreData>,
    selected: &[PreviewRow],
    subscription_url: Option<&str>,
) -> CmdResult<ImportOutcome> {
    if selected.is_empty() {
        return Err(invalid("请选择要导入的连接。"));
    }
    let mut guard = store.lock().map_err(|_| invalid("本地连接库暂不可用。"))?;
    verify_subscription(&guard, subscription_url)?;
    let mut working = guard.clone();
    let result = stage(&mut working, selected, subscription_url.is_some())?;
    storage::save_store(&working)?;
    *guard = working;
    Ok(result)
}

fn stage(
    working: &mut StoreData,
    selected: &[PreviewRow],
    subscription: bool,
) -> CmdResult<ImportOutcome> {
    let mut result = ImportOutcome::default();
    for (index, row) in selected.iter().enumerate() {
        row.connection.validate(index + 1)?;
        let current = if subscription {
            classify_subscription(&row.connection, &working.credentials)
        } else {
            classify(&row.connection, &working.credentials)
        };
        if current != row.status {
            return Err(invalid("本地连接已变化。请重新加载预览后再试。"));
        }
        match &row.status {
            Status::New => {
                if row.connection.client.is_none() {
                    return Err(invalid(format!(
                        "请为第 {} 条连接补填三位集团编号。",
                        index + 1
                    )));
                }
                let now = Utc::now();
                let mut draft = row.connection.draft();
                draft.id = Uuid::new_v4().to_string();
                // Resolve only locally discovered executables. Config files carry a version, never a path.
                draft.sap_gui_path = row
                    .gui_path
                    .clone()
                    .filter(|path| crate::sap_automation::validate_gui_launcher(path).is_ok());
                draft.created_at = now;
                draft.updated_at = now;
                draft.group_id = storage::get_default_group_id(working);
                if let Some(group) = &draft.group_id {
                    storage::add_credential_to_group(working, &draft.id, group)?;
                }
                working.credentials.push(draft);
                result.added += 1;
            }
            Status::Update { local_id, .. } => {
                let saved = working
                    .credentials
                    .iter_mut()
                    .find(|entry| entry.id == *local_id)
                    .ok_or_else(|| invalid("本地连接已不存在。请重新打开文件核对。"))?;
                // Update only the display name. The local name used by SAP Logon and credential binding are personal settings.
                saved.display_name = Some(row.connection.name.clone());
                saved.updated_at = Utc::now();
                result.updated += 1;
            }
            Status::RouteUpdate { local_id, .. } => {
                let saved = working
                    .credentials
                    .iter_mut()
                    .find(|entry| entry.id == *local_id)
                    .ok_or_else(|| invalid("本地连接已不存在。请重新检查连接更新。"))?;
                let draft = row.connection.draft();
                saved.config_id = draft.config_id;
                saved.connection_type = draft.connection_type;
                saved.app_server = draft.app_server;
                saved.system_number = draft.system_number;
                saved.message_server = draft.message_server;
                saved.message_server_port = draft.message_server_port;
                saved.logon_group = draft.logon_group;
                saved.saprouter = draft.saprouter;
                if row.connection.client.is_some() {
                    saved.client = draft.client;
                }
                saved.updated_at = Utc::now();
                result.updated += 1;
            }
            Status::Identical | Status::Conflict { .. } => {
                return Err(invalid("当前选择含有已保存或目标冲突的连接。"))
            }
        }
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example() -> ConfigFile {
        ConfigFile::decode(
            br#"{
            "formatVersion": 1,
            "connections": [{
                "id": "example-01", "name": "Example ERP", "systemId": "TST",
                "connectionType": "direct", "appServer": "erp.example.invalid",
                "systemNumber": "00", "client": "030"
            }]
        }"#,
        )
        .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn subscription_can_supply_a_gui_package_address() {
        let mut json = serde_json::to_value(example()).unwrap();
        assert!(!json.as_object().unwrap().contains_key("sapGuiDownloadUrl"));
        let url = "https://sap.example.invalid/downloads/SAP-GUI.zip";
        json["sapGuiDownloadUrl"] = url.into();
        let file = ConfigFile::decode(&serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(file.sap_gui_download_url(), Some(url));
        json["sapGuiDownloadUrl"] = "http://sap.example.invalid/SAP-GUI.zip".into();
        assert!(ConfigFile::decode(&serde_json::to_vec(&json).unwrap()).is_err());
    }

    #[test]
    fn exported_file_only_contains_connection_fields() {
        let mut saved = example().connections[0].draft();
        saved.id = "local-01".into();
        saved.username = "local-account".into();
        saved.password = "synthetic-value".into();
        saved.encrypted_password = "synthetic-ciphertext".into();
        saved.sap_gui_path = Some("local-launcher.exe".into());
        saved.script_path = Some("local-script.json".into());
        saved.post_login_action = Some("local-action".into());
        let mut data = storage::create_empty_store();
        data.credentials.push(saved);
        let exported = export_data(&Mutex::new(data), &["local-01".into()]).unwrap();
        let json = serde_json::to_value(&exported).unwrap();
        let entry = json["connections"][0].as_object().unwrap();
        for field in [
            "username",
            "password",
            "encryptedPassword",
            "sapGuiPath",
            "scriptPath",
            "postLoginAction",
        ] {
            assert!(
                !entry.contains_key(field),
                "unexpected portable field: {field}"
            );
        }
        let reloaded = ConfigFile::decode(&serde_json::to_vec(&json).unwrap()).unwrap();
        assert_eq!(reloaded.connections[0].id, "example-01");
        assert_eq!(reloaded.connections[0].client.as_deref(), Some("030"));
    }

    #[test]
    fn rejects_unrecognized_fields_and_password_bearing_routes() {
        let mut json = serde_json::to_value(example()).unwrap();
        json["connections"][0]["password"] = "synthetic-value".into();
        let error = ConfigFile::decode(&serde_json::to_vec(&json).unwrap()).unwrap_err();
        assert!(!error.to_string().contains("synthetic-value"));
        let mut file = example();
        file.connections[0].saprouter = Some("/H/router.example.invalid/W/synthetic-value".into());
        assert!(file.validate().is_err());
    }

    #[test]
    fn reimport_and_target_changes_preserve_local_details() {
        let mut file = example();
        let store = Mutex::new(storage::create_empty_store());
        let rows = preview(&store, &file, &HashMap::new()).unwrap();
        let mut data = store.into_inner().unwrap();
        assert_eq!(stage(&mut data, &rows, false).unwrap().added, 1);
        data.credentials[0].username = "local-account".into();
        data.credentials[0].encrypted_password = "synthetic-ciphertext".into();
        assert_eq!(
            classify(&file.connections[0], &data.credentials),
            Status::Identical
        );
        file.connections[0].name = "Renamed ERP".into();
        let status = classify(&file.connections[0], &data.credentials);
        assert!(matches!(status, Status::Update { .. }));
        let update = PreviewRow {
            connection: file.connections[0].clone(),
            status,
            gui_path: None,
        };
        assert_eq!(stage(&mut data, &[update], false).unwrap().updated, 1);
        file.connections[0].app_server = Some("another.example.invalid".into());
        assert!(matches!(
            classify(&file.connections[0], &data.credentials),
            Status::Conflict { .. }
        ));
        assert_eq!(data.credentials[0].username, "local-account");
        assert_eq!(
            data.credentials[0].encrypted_password,
            "synthetic-ciphertext"
        );
        assert_eq!(data.credentials[0].app_server, "erp.example.invalid");
    }

    #[test]
    fn client_must_be_filled_before_adding() {
        let mut file = example();
        file.connections[0].client = None;
        let store = Mutex::new(storage::create_empty_store());
        let mut rows = preview(&store, &file, &HashMap::new()).unwrap();
        let mut data = store.into_inner().unwrap();
        assert!(stage(&mut data, &rows, false).is_err());
        assert!(data.credentials.is_empty());
        rows[0].connection.client = Some("000".into());
        assert_eq!(stage(&mut data, &rows, false).unwrap().added, 1);
        assert_eq!(data.credentials[0].client, "000");
    }

    #[test]
    fn subscription_updates_route_and_client_without_losing_local_details() {
        let url = "https://sap.example.invalid/fur/connections.sapconfig";
        let mut file = example();
        let mut saved = file.connections[0].draft();
        saved.id = "local-id".into();
        saved.display_name = Some("Personal alias".into());
        saved.username = "local-account".into();
        saved.is_favorite = true;
        saved.sap_gui_path = Some("D:/SAP/sapshcut.exe".into());
        let mut data = storage::create_empty_store();
        data.settings.connection_config_url = Some(url.into());
        data.credentials.push(saved);
        let first = &mut file.connections[0];
        first.name = "New shared name".into();
        first.app_server = Some("erp-new.example.invalid".into());
        first.system_number = Some("01".into());
        first.client = Some("000".into());
        first.saprouter = Some("/H/router.example.invalid".into());
        let mut next = first.clone();
        next.id = "example-02".into();
        next.app_server = Some("erp-other.example.invalid".into());
        file.connections.push(next);

        let store = Mutex::new(data);
        let rows = preview_subscription(&store, &file, url).unwrap();
        assert!(matches!(rows[0].status, Status::RouteUpdate { .. }));
        assert_eq!(rows[1].status, Status::New);
        assert!(preview_subscription(&store, &file, "https://sap.example.invalid/other").is_err());
        {
            let mut data = store.lock().unwrap();
            let mut stale = data.clone();
            stale.credentials[0].app_server = "changed-locally.example.invalid".into();
            assert!(stage(&mut stale, &rows[..1], true).is_err());
            assert_eq!(stage(&mut data, &rows[..1], true).unwrap().updated, 1);
            let saved = &data.credentials[0];
            assert_eq!(saved.id, "local-id");
            assert_eq!(saved.display_name.as_deref(), Some("Personal alias"));
            assert_eq!(saved.username, "local-account");
            assert_eq!(saved.sap_gui_path.as_deref(), Some("D:/SAP/sapshcut.exe"));
            assert!(saved.is_favorite);
            assert_eq!(saved.app_server, "erp-new.example.invalid");
            assert_eq!(saved.system_number, "01");
            assert_eq!(saved.client, "000");
            assert_eq!(saved.saprouter, "/H/router.example.invalid");
        }
        let rows = preview_subscription(&store, &file, url).unwrap();
        assert_eq!(rows[0].status, Status::Identical);
        assert_eq!(rows[1].status, Status::New);
    }

    #[test]
    fn subscription_refuses_to_change_sid_or_duplicate_a_local_target() {
        let file = example();
        let first = &file.connections[0];
        let mut saved = first.draft();
        saved.id = "local-01".into();
        let mut changed = first.clone();
        changed.system_id = "PRD".into();
        assert!(matches!(
            classify_subscription(&changed, &[saved.clone()]),
            Status::Conflict { .. }
        ));
        changed.system_id.clone_from(&first.system_id);
        changed.app_server = Some("duplicate.example.invalid".into());
        let mut other = changed.draft();
        other.id = "local-02".into();
        other.config_id = Some("other".into());
        assert!(matches!(
            classify_subscription(&changed, &[saved, other]),
            Status::Conflict { .. }
        ));
    }
}
