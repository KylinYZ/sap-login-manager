use crate::models::SapConnection;
use std::path::{Path, PathBuf};
use thiserror::Error;
use xmltree::Element;

#[derive(Error, Debug)]
pub enum SapParserError {
    #[error("IO 错误: {0}")]
    Io(#[from] std::io::Error),
    #[error("XML 解析错误: {0}")]
    XmlParse(String),
}

/// 从注册表读取 SAP Landscape 文件路径
#[cfg(target_os = "windows")]
fn get_landscape_paths() -> Result<Vec<PathBuf>, SapParserError> {
    use std::collections::HashSet;
    use winreg::RegKey;
    use winreg::enums::*;

    let mut paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut add = |p: PathBuf| {
        if seen.insert(p.clone()) {
            paths.push(p);
        }
    };

    let landscape_keys = [
        "CoreLandscapeFile",
        "CoreLandscapeFileOnServer",
        "LandscapeFormatXMLFile",
        "LandscapeFileOnServer",
        "UserLandscapeFile",
        "LandscapeFile",
    ];

    // HKCU: SAPLogon 根
    let hkcu = RegKey::predef(HKEY_CURRENT_USER);
    if let Ok(sap_logon) = hkcu.open_subkey("Software\\SAP\\SAPLogon") {
        // 1) Options 子键
        if let Ok(options) = sap_logon.open_subkey("Options") {
            for key_name in &landscape_keys {
                if let Ok(path) = options.get_value::<String, _>(key_name) {
                    add(PathBuf::from(path));
                }
            }
        }

        // 2) LandscapeFilesLastUsed 子键（最可靠的"最近使用"记录）
        if let Ok(last_used) = sap_logon.open_subkey("LandscapeFilesLastUsed") {
            for key_name in &landscape_keys {
                if let Ok(path) = last_used.get_value::<String, _>(key_name) {
                    add(PathBuf::from(path));
                }
            }
        }

        // 3) LandscapeFilesInUse_* 子键（动态后缀，需枚举）
        //    SAPLogon 运行时会写入 LandscapeFilesInUse_<pid>
        if let Ok(subkeys) = sap_logon.enum_keys().collect::<Result<Vec<_>, _>>() {
            for sk in subkeys {
                if sk.starts_with("LandscapeFilesInUse") {
                    if let Ok(in_use) = sap_logon.open_subkey(&sk) {
                        for key_name in &landscape_keys {
                            if let Ok(path) = in_use.get_value::<String, _>(key_name) {
                                add(PathBuf::from(path));
                            }
                        }
                    }
                }
            }
        }

        // 4) ConfigFilesLastUsed / ConfigFilesInUse_* 子键（旧版 saplogon.ini 等）
        for cfg_sub in ["ConfigFilesLastUsed", "ConfigFilesInUse"] {
            if let Ok(cfg) = sap_logon.open_subkey(cfg_sub) {
                for key_name in [
                    "ConnectionConfigFile",
                    "TreeConfigFile",
                    "ShortcutConfigFile",
                ] {
                    if let Ok(path) = cfg.get_value::<String, _>(key_name) {
                        add(PathBuf::from(path));
                    }
                }
            }
        }
        // ConfigFilesInUse_<pid> 动态后缀
        if let Ok(subkeys) = sap_logon.enum_keys().collect::<Result<Vec<_>, _>>() {
            for sk in subkeys {
                if sk.starts_with("ConfigFilesInUse") {
                    if let Ok(cfg) = sap_logon.open_subkey(&sk) {
                        for key_name in [
                            "ConnectionConfigFile",
                            "TreeConfigFile",
                            "ShortcutConfigFile",
                        ] {
                            if let Ok(path) = cfg.get_value::<String, _>(key_name) {
                                add(PathBuf::from(path));
                            }
                        }
                    }
                }
            }
        }
    }

    // HKLM: Options 子键
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        if let Ok(sap_key) =
            hklm.open_subkey_with_flags("Software\\SAP\\SAPLogon\\Options", KEY_READ | view)
        {
            for key_name in &landscape_keys {
                if let Ok(path) = sap_key.get_value::<String, _>(key_name) {
                    add(PathBuf::from(path));
                }
            }
        }
    }

    // 默认路径兜底
    if let Ok(programdata) = std::env::var("PROGRAMDATA") {
        let default_path = PathBuf::from(programdata)
            .join("SAP")
            .join("SAPUILandscapeGlobal.xml");
        if default_path.exists() {
            add(default_path);
        }
    }

    if let Ok(appdata) = std::env::var("APPDATA") {
        let user_path = PathBuf::from(&appdata)
            .join("SAP")
            .join("Common")
            .join("SAPUILandscape.xml");
        if user_path.exists() {
            add(user_path);
        }
        let global = PathBuf::from(appdata)
            .join("SAP")
            .join("Common")
            .join("SAPUILandscapeGlobal.xml");
        if global.exists() {
            add(global);
        }
    }

    Ok(paths)
}

#[cfg(not(target_os = "windows"))]
fn get_landscape_paths() -> Result<Vec<PathBuf>, SapParserError> {
    Ok(Vec::new())
}

/// 解析 SAPUILandscape.xml 文件
///
/// 真实 XML 结构：
///
/// ```xml
/// <Landscape>
///   <Workspaces><Workspace name="Local"><Item serviceid="<uuid>"/></Workspace></Workspaces>
///   <Services><Service uuid="..." name="..." systemid="..." server="host:32NN"
///            mode="1" msid="..." routerid="..."/></Services>
///   <Routers><Router uuid="..." router="/H/..."/></Routers>
///   <Messageservers><Messageserver uuid="..." name="..." host="..."/></Messageservers>
/// </Landscape>
/// ```
pub fn parse_landscape_file(path: &Path) -> Result<Vec<SapConnection>, SapParserError> {
    let (connections, errors) = scan_landscapes([path.to_path_buf()], None, |_, _| {});
    if connections.is_empty() && !errors.is_empty() {
        return Err(SapParserError::XmlParse(errors.join("；")));
    }
    Ok(connections)
}

fn parse_documents(
    documents: &[(PathBuf, Element)],
    errors: &mut Vec<String>,
) -> Vec<SapConnection> {
    use std::collections::{HashMap, HashSet};
    let mut routers = HashMap::new();
    let mut message_servers = HashMap::new();
    let mut conflicting_routers = HashSet::new();
    let mut conflicting_servers = HashSet::new();
    let mut workspaces = HashMap::new();
    for (_, root) in documents {
        for router in section(root, "Routers", "Router") {
            if let (Some(id), Some(router)) =
                (attribute(router, "uuid"), attribute(router, "router"))
            {
                let id = id.to_ascii_lowercase();
                if routers
                    .insert(id.clone(), router)
                    .is_some_and(|old| old != router)
                {
                    conflicting_routers.insert(id);
                }
            }
        }
        for server in section(root, "Messageservers", "Messageserver") {
            if let (Some(id), Some(host)) = (attribute(server, "uuid"), attribute(server, "host")) {
                let id = id.to_ascii_lowercase();
                let value = (host, attribute(server, "port"));
                if message_servers
                    .insert(id.clone(), value)
                    .is_some_and(|old| old != value)
                {
                    conflicting_servers.insert(id);
                }
            }
        }
        for workspace in section(root, "Workspaces", "Workspace") {
            let name = attribute(workspace, "name").unwrap_or("默认");
            for item in named_children(workspace, "Item") {
                if let Some(id) = attribute(item, "serviceid") {
                    workspaces.entry(id.to_ascii_lowercase()).or_insert(name);
                }
            }
        }
    }

    let mut result = Vec::new();
    let mut distinct = HashSet::new();
    for (path, root) in documents {
        for service in section(root, "Services", "Service") {
            if attribute(service, "type") != Some("SAPGUI") {
                continue;
            }
            let Some(name) = attribute(service, "name") else {
                continue;
            };
            let uuid = attribute(service, "uuid");
            let router_id = attribute(service, "routerid").map(str::to_ascii_lowercase);
            let ms_id = attribute(service, "msid").map(str::to_ascii_lowercase);
            let saprouter = router_id.as_ref().and_then(|id| routers.get(id).copied());
            let message_server = ms_id
                .as_ref()
                .and_then(|id| message_servers.get(id).copied());
            let unresolved_reference = router_id
                .as_ref()
                .is_some_and(|id| saprouter.is_none() || conflicting_routers.contains(id))
                || ms_id
                    .as_ref()
                    .is_some_and(|id| message_server.is_none() || conflicting_servers.contains(id));
            if unresolved_reference {
                errors.push(format!(
                    "{}：{} 的路由或消息服务器引用缺失或冲突",
                    path.display(),
                    name
                ));
            }
            let load_balancing = ms_id.is_some() || attribute(service, "mode") == Some("0");
            let raw_server = attribute(service, "server");
            let (server, system_number, group) = if load_balancing {
                (None, None, raw_server)
            } else if let Some((host, port)) = raw_server.and_then(|s| s.rsplit_once(':')) {
                (
                    Some(host),
                    Some(
                        port.as_bytes()
                            .strip_prefix(b"32")
                            .filter(|rest| rest.len() == 2)
                            .and_then(|rest| std::str::from_utf8(rest).ok())
                            .unwrap_or(port),
                    ),
                    None,
                )
            } else {
                (raw_server, None, None)
            };
            let connection = SapConnection {
                name: name.to_owned(),
                description: attribute(service, "description").map(str::to_owned),
                server: server.map(str::to_owned),
                system_number: system_number.map(str::to_owned),
                system_id: attribute(service, "systemid").map(str::to_owned),
                group: group.map(str::to_owned),
                service: None,
                connection_type: Some(
                    if load_balancing {
                        "load_balancing"
                    } else {
                        "direct"
                    }
                    .to_owned(),
                ),
                workspace_name: uuid
                    .and_then(|id| workspaces.get(&id.to_ascii_lowercase()))
                    .map(|name| (*name).to_owned()),
                saprouter: saprouter.map(str::to_owned),
                message_server: message_server.map(|(host, _)| host.to_owned()),
                message_server_port: message_server.and_then(|(_, port)| port).map(str::to_owned),
                logon_group: group.map(str::to_owned),
                uuid: uuid.map(str::to_owned),
                sncop: attribute(service, "sncop").map(str::to_owned),
                snc_name: attribute(service, "sncname").map(str::to_owned),
                client: attribute(service, "client").map(str::to_owned),
                language: attribute(service, "language").map(str::to_owned),
                source_file: path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                unresolved_reference,
            };
            if distinct.insert(crate::commands::sap::landscape_row_key(&connection)) {
                result.push(connection);
            }
        }
    }
    result
}

fn attribute<'a>(element: &'a Element, key: &str) -> Option<&'a str> {
    element
        .attributes
        .get(key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
}

fn named_children<'a>(parent: &'a Element, name: &'a str) -> impl Iterator<Item = &'a Element> {
    parent
        .children
        .iter()
        .filter_map(|child| child.as_element())
        .filter(move |child| child.name == name)
}

fn section<'a>(
    root: &'a Element,
    name: &'a str,
    item: &'a str,
) -> impl Iterator<Item = &'a Element> {
    named_children(root, name).flat_map(move |section| named_children(section, item))
}

/// Accept filesystem references. File URLs may use percent-encoded paths and UNC authorities.
fn include_url_to_path(url: &str) -> Option<PathBuf> {
    if url.contains('\0') || url.is_empty() {
        return None;
    }
    let Some(rest) = url.strip_prefix("file://") else {
        return (!url.contains("://")).then(|| PathBuf::from(url));
    };
    let mut decoded = Vec::with_capacity(rest.len());
    let mut encoded = rest.bytes();
    while let Some(byte) = encoded.next() {
        if byte == b'%' {
            let high = (encoded.next()? as char).to_digit(16)? as u8;
            let low = (encoded.next()? as char).to_digit(16)? as u8;
            decoded.push(high * 16 + low);
        } else {
            decoded.push(byte);
        }
    }
    let decoded = String::from_utf8(decoded).ok()?;
    if decoded.contains('\0') {
        return None;
    }
    let url_path = decoded
        .strip_prefix("localhost/")
        .map(|s| format!("/{s}"))
        .unwrap_or(decoded);
    if cfg!(windows) && url_path.as_bytes().get(2) == Some(&b':') && url_path.starts_with('/') {
        Some(PathBuf::from(&url_path[1..]))
    } else if url_path.starts_with('/') || url_path.as_bytes().get(1) == Some(&b':') {
        Some(PathBuf::from(url_path))
    } else {
        Some(PathBuf::from(format!("//{url_path}")))
    }
}

pub fn get_all_sap_connections_with_errors() -> (Vec<SapConnection>, Vec<String>) {
    let (connections, errors, _) = discover(false);
    (connections, errors)
}

/// Enumerate installations and load local connections under the same scan deadline.
pub fn discover_sap_logon() -> (Vec<SapConnection>, Vec<String>, usize) {
    discover(true)
}

fn discover(include_installations: bool) -> (Vec<SapConnection>, Vec<String>, usize) {
    // Retain at most one worker if Windows blocks on a share.
    use std::sync::atomic::{AtomicBool, Ordering};
    static SCANNING: AtomicBool = AtomicBool::new(false);
    if SCANNING.swap(true, Ordering::AcqRel) {
        return (
            Vec::new(),
            vec!["上次读取仍在等待系统响应，请稍后重试。".into()],
            0,
        );
    }
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let progress = std::sync::Arc::new(std::sync::Mutex::new((Vec::new(), Vec::new())));
    let worker_progress = progress.clone();
    let gui_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let worker_gui_count = gui_count.clone();
    if let Err(error) = std::thread::Builder::new().spawn(move || {
        let (connections, errors) = match get_landscape_paths() {
            Ok(paths) => scan_landscapes(
                paths.into_iter().filter(|p| {
                    p.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("xml"))
                }),
                None,
                |documents, errors| {
                    if let Ok(mut snapshot) = worker_progress.lock() {
                        *snapshot = (documents.to_vec(), errors.to_vec());
                    }
                },
            ),
            Err(error) => (Vec::new(), vec![error.to_string()]),
        };
        let count = if include_installations {
            crate::sap_automation::installed_gui_launchers().len()
        } else {
            0
        };
        worker_gui_count.store(count, Ordering::Release);
        SCANNING.store(false, Ordering::Release);
        let _ = send.send((connections, errors, count));
    }) {
        SCANNING.store(false, Ordering::Release);
        return (Vec::new(), vec![error.to_string()], 0);
    }
    receive
        .recv_timeout(std::time::Duration::from_secs(8))
        .unwrap_or_else(|_| {
            let (documents, mut errors) = progress
                .lock()
                .map(|mut state| std::mem::take(&mut *state))
                .unwrap_or_default();
            errors.push("读取 SAP Logon 配置超时，请检查共享路径后重新读取。".into());
            (
                parse_documents(&documents, &mut errors),
                errors,
                gui_count.load(Ordering::Acquire),
            )
        })
}

/// Parse an explicit offline fixture. Resolve references only within its directory.
#[doc(hidden)]
pub fn scan_preview_landscape(path: &Path) -> (Vec<SapConnection>, Vec<String>) {
    if !path.is_file() {
        return (Vec::new(), Vec::new());
    }
    let Some(root) = path.parent().and_then(|root| root.canonicalize().ok()) else {
        return (Vec::new(), vec!["无法访问预览数据目录。".into()]);
    };
    scan_landscapes([path.to_path_buf()], Some(&root), |_, _| {})
}

fn scan_landscapes(
    paths: impl IntoIterator<Item = PathBuf>,
    preview_root: Option<&Path>,
    mut progress: impl FnMut(&[(PathBuf, Element)], &[String]),
) -> (Vec<SapConnection>, Vec<String>) {
    use std::collections::{HashSet, VecDeque};
    let mut queue: VecDeque<_> = paths.into_iter().map(|path| (path, 0)).collect();
    let mut seen = HashSet::new();
    let mut documents = Vec::new();
    let mut errors = Vec::new();
    while let Some((path, depth)) = queue.pop_front() {
        if depth > 12 || seen.len() >= 128 {
            errors.push("SAP Logon 引用层级或文件数超过读取上限。".into());
            break;
        }
        let canonical = path.canonicalize();
        if let (Some(root), Ok(path)) = (preview_root, &canonical) {
            if !path.starts_with(root) {
                errors.push("预览数据的引用超出隔离目录，已跳过。".into());
                continue;
            }
        }
        let key = canonical.unwrap_or_else(|_| path.clone());
        if !seen.insert(key.clone()) {
            continue;
        }
        let read_path = if preview_root.is_some() { &key } else { &path };
        match crate::bat_parser::read_bat_file(read_path)
            .and_then(|content| Element::parse(content.as_bytes()).map_err(|e| e.to_string()))
        {
            Ok(root) if root.name == "Landscape" => {
                for include in section(&root, "Includes", "Include") {
                    let Some(reference) = attribute(include, "url").and_then(include_url_to_path)
                    else {
                        errors.push(format!("{}：存在不支持的 Include 地址", path.display()));
                        continue;
                    };
                    if preview_root.is_some()
                        && reference.components().any(|component| {
                            matches!(
                                component,
                                std::path::Component::ParentDir
                                    | std::path::Component::Prefix(_)
                                    | std::path::Component::RootDir
                            )
                        })
                    {
                        errors.push("预览数据的引用超出隔离目录，已跳过。".into());
                        continue;
                    }
                    let resolved = if reference.is_absolute() {
                        reference
                    } else {
                        path.parent()
                            .unwrap_or_else(|| Path::new("."))
                            .join(reference)
                    };
                    queue.push_back((resolved, depth + 1));
                }
                documents.push((path, root));
            }
            Ok(_) => errors.push(format!("{}：缺少 Landscape 根节点", path.display())),
            Err(error) => errors.push(format!("{}：{error}", path.display())),
        }
        progress(&documents, &errors);
    }
    let connections = parse_documents(&documents, &mut errors);
    (connections, errors)
}

/// 兼容入口：全部失败时返回带路径的 Err；部分失败的连接与错误请改用
/// [`get_all_sap_connections_with_errors`]，由 UI 一并展示。
pub fn get_all_sap_connections() -> Result<Vec<SapConnection>, SapParserError> {
    let (conns, errors) = get_all_sap_connections_with_errors();
    if conns.is_empty() && !errors.is_empty() {
        return Err(SapParserError::XmlParse(errors.join("; ")));
    }
    Ok(conns)
}

#[cfg(test)]
mod discovery_tests {
    use super::*;
    use crate::commands::sap::{LandscapeStatus, landscape_preview, landscape_row_key};

    struct Fixtures(PathBuf);
    impl Fixtures {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("sap-landscape-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, file: &str, contents: &str) -> PathBuf {
            let path = self.0.join(file);
            std::fs::write(&path, contents).unwrap();
            path
        }
    }

    impl Drop for Fixtures {
        fn drop(&mut self) {
            for file in std::fs::read_dir(&self.0).into_iter().flatten().flatten() {
                let _ = std::fs::remove_file(file.path());
            }
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    #[test]
    fn includes_resolve_workspace_and_router_with_cycles_and_partial_failures() {
        let fixtures = Fixtures::new();
        let main = fixtures.write("Landscape.xml", r#"<Landscape>
            <Includes><Include url="Referenced.xml"/><Include url="Missing.xml"/><Include url="Corrupt.xml"/></Includes>
            <Workspaces><Workspace name="联调"><Item serviceid="ONE"/></Workspace></Workspaces>
            <Services><Service uuid="one" type="SAPGUI" name="联调系统" systemid="DEV" server="GROUP" msid="msg" routerid="router" client="030"/></Services>
        </Landscape>"#);
        let referenced = fixtures.write("Referenced.xml", r#"<Landscape>
            <Includes><Include url="./Landscape.xml"/></Includes>
            <Routers><Router uuid="router" router="/H/router.example.invalid"/></Routers>
            <Messageservers><Messageserver uuid="msg" host="lb.example.invalid" port="3600"/></Messageservers>
            <Services><Service uuid="two" type="SAPGUI" name="联调系统" systemid="DEV" server="app.example.invalid:3200"/></Services>
        </Landscape>"#);
        fixtures.write("Corrupt.xml", "<Landscape>");
        let (connections, errors) = scan_landscapes([main.clone(), referenced], None, |_, _| {});
        assert_eq!(connections.len(), 2);
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().any(|error| error.contains("Missing.xml")));
        assert!(errors.iter().any(|error| error.contains("Corrupt.xml")));
        let first = &connections[0];
        assert_eq!(first.workspace_name.as_deref(), Some("联调"));
        assert_eq!(first.message_server.as_deref(), Some("lb.example.invalid"));
        assert_eq!(first.message_server_port.as_deref(), Some("3600"));
        assert_eq!(
            first.saprouter.as_deref(),
            Some("/H/router.example.invalid")
        );
        assert_eq!(first.client.as_deref(), Some("030"));
        assert_eq!(connections[1].system_number.as_deref(), Some("00"));
        assert_eq!(connections[0].system_id, connections[1].system_id);
        let repeated = scan_landscapes([main], None, |_, _| {}).0;
        assert_eq!(
            repeated.iter().map(landscape_row_key).collect::<Vec<_>>(),
            connections
                .iter()
                .map(landscape_row_key)
                .collect::<Vec<_>>()
        );
    }

    #[test]
    fn duplicate_service_ids_keep_distinct_targets_and_flag_conflict() {
        let fixtures = Fixtures::new();
        let main = fixtures.write(
            "Landscape.xml",
            r#"<Landscape><Services>
            <Service uuid="one" type="SAPGUI" name="A" server="one.example.invalid:3200"/>
            <Service uuid="ONE" type="SAPGUI" name="A" server="one.example.invalid:3200"/>
            <Service uuid="one" type="SAPGUI" name="A" server="two.example.invalid:3200"/>
            <Service type="SAPGUI" name="A" server="three.example.invalid:3200"/>
            <Service type="SAPGUI" name="A" server="four.example.invalid:3200"/>
        </Services></Landscape>"#,
        );
        let connections = parse_landscape_file(&main).unwrap();
        assert_eq!(connections.len(), 4);
        let statuses = landscape_preview(&connections, &[]);
        assert_eq!(
            statuses
                .values()
                .filter(|status| **status == LandscapeStatus::SourceConflict)
                .count(),
            2
        );
        assert_eq!(
            statuses
                .values()
                .filter(|status| **status == LandscapeStatus::New)
                .count(),
            2
        );
    }

    #[test]
    fn unresolved_router_is_not_importable() {
        let fixtures = Fixtures::new();
        let main = fixtures.write("Landscape.xml", r#"<Landscape><Services>
            <Service uuid="one" type="SAPGUI" name="A" server="one.example.invalid:3200" routerid="missing"/>
        </Services></Landscape>"#);
        let (connections, errors) = scan_landscapes([main], None, |_, _| {});
        assert_eq!(connections.len(), 1);
        assert_eq!(errors.len(), 1);
        assert_eq!(
            landscape_preview(&connections, &[])[&landscape_row_key(&connections[0])],
            LandscapeStatus::Incomplete
        );
    }

    #[test]
    fn preview_reads_only_its_explicit_fixture() {
        let fixtures = Fixtures::new();
        let main = fixtures.write("Landscape.xml", r#"<Landscape><Includes>
            <Include url="../not-in-preview.xml"/><Include url="file://example.invalid/share/blocked.xml"/>
        </Includes></Landscape>"#);
        let (connections, errors) = scan_preview_landscape(&main);
        assert!(connections.is_empty());
        assert_eq!(errors.len(), 2);
        assert!(errors.iter().all(|error| error.contains("超出隔离目录")));
        assert!(
            scan_preview_landscape(&fixtures.0.join("NotFound.xml"))
                .1
                .is_empty()
        );
    }

    #[test]
    fn read_file_url_decorations() {
        let url = if cfg!(windows) {
            "file:///D:/demo/Share%20Name.xml"
        } else {
            "file:///demo/Share%20Name.xml"
        };
        let path = include_url_to_path(url).unwrap();
        assert_eq!(path.file_name().unwrap(), "Share Name.xml");
        assert!(path.is_absolute());
        assert!(include_url_to_path("https://example.invalid/Landscape.xml").is_none());
        assert!(include_url_to_path("file:///temp/%00.xml").is_none());
    }
}
