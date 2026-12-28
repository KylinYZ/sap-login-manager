use std::{path::Path, process::Command};
use thiserror::Error;
// v5 Should #15：登录链路里含明文密码的中间缓冲，析构时自动清零
use zeroize::Zeroizing;

/// CREATE_NO_WINDOW（0x08000000）：派生控制台程序时不弹黑色命令行窗口。
/// 未启用 windows-sys 的 Win32_System_Threading feature，以本地具名常量替代魔数。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 将 UTF-8 字符串转换为系统 ANSI 代码页（CP_ACP，中文环境为 GBK/936）字节序列。
///
/// sapshcut.exe 读取 .bat 文件时按系统 ANSI 代码页解析；若 -sysname 中含中文，
/// 必须以 ANSI 写入，否则中文会被当成多字节 UTF-8 导致乱码/命令行超长。
/// 转换失败或存在无法映射的字符（best-fit 替换）时回退为原始 UTF-8 字节。
#[cfg(target_os = "windows")]
fn utf8_to_ansi_bytes(s: &str) -> Vec<u8> {
    use windows_sys::Win32::Globalization::{CP_ACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    // UTF-8 -> UTF-16
    let wide: Vec<u16> = s.encode_utf16().collect();
    if wide.is_empty() {
        return Vec::new();
    }
    // SAFETY: wide 为非空 UTF-16 缓冲区；两阶段调用（cbMultiByte=0 先量
    // 所需长度，再实际转换）是 WideCharToMultiByte 的文档化用法。
    // WC_NO_BEST_FIT_CHARS + used_default 探测：不可映射字符必须报出来，
    // 否则会被静默 best-fit 改写（如 € → x），与文档承诺的「回退 UTF-8」不符
    unsafe {
        let mut used_default: i32 = 0;
        // 先取所需长度
        let len = WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
            &mut used_default,
        );
        if len <= 0 || used_default != 0 {
            return s.as_bytes().to_vec();
        }
        let mut buf = vec![0u8; len as usize];
        let written = WideCharToMultiByte(
            CP_ACP,
            WC_NO_BEST_FIT_CHARS,
            wide.as_ptr(),
            wide.len() as i32,
            buf.as_mut_ptr(),
            len,
            std::ptr::null(),
            &mut used_default,
        );
        if written <= 0 || used_default != 0 {
            return s.as_bytes().to_vec();
        }
        buf.truncate(written as usize);
        buf
    }
}

#[cfg(not(target_os = "windows"))]
fn utf8_to_ansi_bytes(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

#[derive(Error, Debug)]
pub enum SapAutomationError {
    #[error("启动 SAP GUI 失败: {0}")]
    LaunchFailed(String),
    #[error("SAP GUI 未找到")]
    NotFound,
    #[error("为该连接指定的 SAP GUI 安装不可用，请在连接编辑页重新选择。")]
    BoundGuiUnavailable,
    #[error("连接缺少明确的服务器地址，请在编辑页补全连接参数。")]
    MissingExplicitRoute,
}

/// SAP 自动登录参数
pub struct SapLoginParams {
    pub connection_id: String,
    /// Portable records use their own route even if SAP Logon has a matching name.
    pub explicit_route: bool,
    pub client: String,
    pub username: String,
    pub password: String,
    pub language: String,
    /// 连接类型: "direct" | "load_balancing"
    pub connection_type: String,
    /// 系统标识（SID）
    pub system_id: String,
    /// 应用服务器（直连）
    pub app_server: String,
    /// 实例编号（直连）
    pub system_number: String,
    /// 消息服务器（负载均衡）
    pub message_server: String,
    /// 消息服务器端口（负载均衡）
    pub message_server_port: String,
    /// 登录组（负载均衡）
    pub logon_group: String,
    /// 路由字符串
    pub saprouter: String,
    /// Service UUID（SAP GUI 8.10 的 -uuid 参数）
    pub uuid: String,
    /// SNC 是否启用
    pub snc_enabled: bool,
    /// SNC 名称
    pub snc_name: String,
    /// SNC 保护质量
    pub snc_qop: String,
    /// SNC 是否使用 SSO
    pub snc_sso: bool,
    /// 登录后动作内容（事务码 / 报表名 / ok-code）
    pub post_login_action: Option<String>,
    /// 登录后动作类型: "transaction" | "report" | "command"
    pub post_login_action_type: Option<String>,
    /// 用户设置中的 SAP 路径（安装目录或 SAP 启动程序的完整路径）；
    /// None/空/无效则回落自动检测。优先级：用户设置 > 自动检测
    pub custom_sap_path: Option<String>,
    pub bound_sap_gui_path: Option<String>,
}

/// 设置项定位安装目录，调用者决定使用同目录下的哪个 SAP 启动程序。
pub fn resolve_custom_path(custom: Option<&str>, exe_name: &str) -> Option<String> {
    let path = Path::new(custom?.trim().trim_matches('"'));
    if path.as_os_str().is_empty() {
        return None;
    }
    let dir = if path.is_dir() {
        path
    } else if path.file_name().is_some_and(|name| {
        name.eq_ignore_ascii_case("saplogon.exe") || name.eq_ignore_ascii_case("sapshcut.exe")
    }) {
        path.parent()?
    } else {
        return None;
    };
    let exe = std::path::absolute(dir.join(exe_name)).ok()?;
    exe.is_file().then(|| exe.to_string_lossy().into_owned())
}

/// Validate a concrete launcher before using any credentials.
pub fn validate_gui_launcher(path: &str) -> Result<std::path::PathBuf, SapAutomationError> {
    let path = std::path::Path::new(path.trim());
    let valid_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("sapshcut.exe"));
    if path.is_absolute()
        && valid_name
        && path.is_file()
        && path.with_file_name("sapgui.exe").is_file()
    {
        Ok(path.to_path_buf())
    } else {
        Err(SapAutomationError::BoundGuiUnavailable)
    }
}

/// Offer the automatically detected installation alongside the manual file picker.
pub fn detected_gui_launcher() -> Option<String> {
    find_sapshcut()
        .ok()
        .filter(|path| validate_gui_launcher(path).is_ok())
}

/// Enumerate installed front ends without launching a process or using PATH entries.
pub fn installed_gui_launchers() -> Vec<std::path::PathBuf> {
    #[cfg(windows)]
    {
        use std::collections::HashSet;
        let mut seen = HashSet::new();
        return sap_installation_candidates("sapshcut.exe")
            .into_iter()
            .flat_map(|path| validate_gui_launcher(&path.to_string_lossy()))
            .filter(|path| {
                let key = path.canonicalize().unwrap_or_else(|_| path.clone());
                seen.insert(key.to_string_lossy().to_ascii_lowercase())
            })
            .collect();
    }
    #[cfg(not(windows))]
    Vec::new()
}

/// 直接打开 SAP Logon（不带登录参数）
pub fn open_sap_logon(custom_path: Option<&str>) -> Result<(), SapAutomationError> {
    // 与一键登录共用安装目录设置，这里打开 SAP Logon 列表。
    let saplogon_path = match resolve_custom_path(custom_path, "saplogon.exe") {
        Some(p) => p,
        None => find_saplogon()?,
    };

    Command::new(&saplogon_path)
        .spawn()
        .map_err(|e| SapAutomationError::LaunchFailed(e.to_string()))?;

    Ok(())
}

/// 直接启动 sapshcut.exe 完成自动登录。
///
/// 用户提供的可用脚本格式为：
///   "C:\...\sapshcut.exe" `-user=<user> -pw=<pwd> -language=<lang> -SYSTEM=<SID> -CLIENT=<clnt> -sysname=<连接名>`
///
/// 关键点：
/// - 使用 `-system=<SID>` 而非 `-sid=`（前者才是 sapshcut 识别的参数）。
/// - 不默认追加 `-maxgui`、不默认追加 `-gui=`，与用户可用脚本保持一致；
///   仅当存在显式服务器信息（直连/负载均衡/SNC）时才补充 `-gui=`。
/// - 通过 CreateProcessW 直接传参（raw_arg 不做自动引号包裹），
///   不再生成 .bat 临时文件，消除命令注入风险和明文密码磁盘残留。
pub fn login_to_sap(params: &SapLoginParams) -> Result<(), SapAutomationError> {
    // 优先级：连接绑定 > 全局安装目录设置 > 自动检测。
    let sapshcut_path = if let Some(path) = &params.bound_sap_gui_path {
        validate_gui_launcher(path)?.to_string_lossy().into_owned()
    } else {
        match resolve_custom_path(params.custom_sap_path.as_deref(), "sapshcut.exe") {
            Some(path) => path,
            None => find_sapshcut()?,
        }
    };
    log::info!("sapshcut 路径: {}", sapshcut_path);
    log::info!(
        "连接 ID: {}, 客户端: {}, 用户: {}",
        params.connection_id,
        params.client,
        params.username
    );

    // 收集独立参数（对齐用户可用 BAT 脚本的顺序与格式）。
    // v5 Should #15：args 里含 `-pw=` 明文，用 Zeroizing 持有，函数返回时
    // 连同所有中间副本一起清零（此前只 drop，明文残留在已释放堆内存）。
    let mut args: Vec<Zeroizing<String>> = Vec::new();

    // -user：用户名
    if !params.username.is_empty() {
        args.push(Zeroizing::new(format!("-user={}", params.username)));
    }

    // -pw：密码（SNC SSO 模式下不传密码，由 SNC 完成认证）
    if !params.snc_enabled || !params.snc_sso {
        args.push(Zeroizing::new(format!("-pw={}", params.password)));
    }

    // -language：登录语言
    if !params.language.is_empty() {
        args.push(Zeroizing::new(format!("-language={}", params.language)));
    }

    // -system：系统标识（SID）——注意是 -system= 而不是 -sid=
    if !params.system_id.is_empty() {
        args.push(Zeroizing::new(format!("-system={}", params.system_id)));
    }

    // -client：集团
    if !params.client.is_empty() {
        args.push(Zeroizing::new(format!("-client={}", params.client)));
    }

    if let Some(argument) = connection_argument(params)? {
        args.push(Zeroizing::new(argument));
    }

    // SNC 参数：SSO 模式下不传 -snc_name/-snc_qop（SNC 信息从 SAP Logon 配置通过 -sysname 读取）
    // 仅在 SNC 启用且非 SSO 模式下显式传 SNC 参数
    if params.snc_enabled && (!params.snc_sso || params.explicit_route) && !params.snc_name.is_empty() {
        args.push(Zeroizing::new(format!("-snc_name={}", params.snc_name)));
        if !params.snc_qop.is_empty() {
            args.push(Zeroizing::new(format!("-snc_qop={}", params.snc_qop)));
        }
    }

    // 登录后动作：登录成功后直接执行（SAP Note 103019 的 -type/-command 组合）
    // -type=Transaction | Report | Command；-command 为不带 /n 前缀的 ok-code，
    // 含空格时需用双引号包裹（Windows 参数解析层面）。
    if let (Some(action_type), Some(action)) =
        (&params.post_login_action_type, &params.post_login_action)
    {
        if !action.trim().is_empty() {
            let sap_type = match action_type.as_str() {
                "report" => "Report",
                "command" => "Command",
                _ => "Transaction",
            };
            args.push(Zeroizing::new(format!("-type={}", sap_type)));
            // 引号包裹统一由启动循环里的 quote_value_part 处理——此处若预包裹，
            // 循环会二次包裹（内部引号再转义为 \"），sapshcut 收到带字面引号
            // 的值导致登录后动作静默失效
            args.push(Zeroizing::new(format!("-command={}", action.trim())));
        }
    }

    // 脱敏日志（不打印密码）；脱敏副本里不含明文，可安全 clone
    let safe_args: Vec<String> = args
        .iter()
        .map(|a| {
            if a.starts_with("-pw=") {
                "-pw=***".to_string()
            } else {
                a.as_str().to_string()
            }
        })
        .collect();
    log::info!("登录参数: {}", safe_args.join(" "));

    // 命令行长度保护：sapshcut 上限约 4000 字符。按 ANSI 字节数估算，
    // 因为 sapshcut 读取的是 ANSI 编码内容（中文按 GBK 为 2 字节）。
    // v5 Should #15：不再把含密码的完整命令行拼成一个大 String —— 改为
    // 逐参数累加字节数，转换缓冲也用 Zeroizing 持有，避免明文散落堆上。
    let mut ansi_len = Zeroizing::new(utf8_to_ansi_bytes(&format!("\"{}\" ", sapshcut_path))).len();
    for arg in &args {
        let bytes = Zeroizing::new(utf8_to_ansi_bytes(arg.as_str()));
        ansi_len += bytes.len() + 1; // 参数间的空格
    }
    if ansi_len > 3800 {
        log::error!("命令行过长: {} 字节（上限约 4000）", ansi_len);
        return Err(SapAutomationError::LaunchFailed(format!(
            "登录命令行过长（{} 字节，超过 SAP 上限 4000）。请检查该连接的服务器/路由等字段是否异常。",
            ansi_len
        )));
    }

    // 工作目录设为 sapshcut.exe 所在目录（SAP GUI 需加载同目录 DLL）
    let working_dir = std::path::Path::new(&sapshcut_path)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
    log::info!("工作目录: {:?}", working_dir);

    // 直接启动 sapshcut.exe，通过 CreateProcessW 传递 Unicode 命令行参数。
    // raw_arg 跳过 std 的自动转义；含空格的值手动用引号包住值部分
    // （`-pw="ab cd"` 经 CRT 解析为单参数 `-pw=ab cd`），否则值会在空格处
    // 裂开、sapshcut 收到错误密码——登录静默失败。值内部引号按 Windows
    // CRT 规则转义为 \"。不再生成 .bat 临时文件，消除命令注入风险和明文
    // 密码磁盘残留。
    let mut cmd = Command::new(&sapshcut_path);
    cmd.current_dir(&working_dir);
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
        for arg in &args {
            // quote_value_part 的返回值同样含明文密码，Zeroizing 包裹后
            // 每轮循环结束即清零（Command 内部副本由 OS 进程边界持有）
            let quoted = Zeroizing::new(quote_value_part(arg.as_str()));
            cmd.raw_arg(quoted.as_str());
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        for arg in &args {
            cmd.arg(arg.as_str());
        }
    }
    match cmd.spawn() {
        Ok(child) => {
            log::info!("sapshcut 已启动, PID: {}", child.id());
            // Child 在 drop 时不会等待进程退出，直接丢弃句柄即可
            drop(child);
            Ok(())
        }
        Err(e) => {
            log::error!("sapshcut 启动失败: {}", e);
            Err(SapAutomationError::LaunchFailed(e.to_string()))
        }
    }
}

/// 对 `-key=value` 形式的参数按 Windows CRT 规则包引号：
/// 值含空格/引号/制表符时，仅给值部分加引号（键保持在引号外，
/// 保证 sapshcut 仍按 `-key=` 前缀识别参数），值内部反斜杠双写、
/// 引号转义为 \"。反斜杠双写是 CRT 语义要求：值尾单个 `\` 紧邻闭引号
/// 会被解析为字面引号（`\"`），引号不闭合吞掉后续所有参数。
fn quote_value_part(arg: &str) -> String {
    let esc = |v: &str| v.replace('\\', "\\\\").replace('"', "\\\"");
    let needs_quote = arg.chars().any(|c| c == ' ' || c == '\t' || c == '"');
    if !needs_quote {
        // 不加引号的裸值中 `\` 与 `"` 均无特殊语义，原样保留
        return arg.to_string();
    }
    match arg.split_once('=') {
        Some((key, value)) => format!("{}=\"{}\"", key, esc(value)),
        None => format!("\"{}\"", esc(arg)),
    }
}

/// 构建 -gui 路由字符串（直连 / 负载均衡 / SAProuter / SNC 无 SSO）。
/// 返回 None 表示无显式服务器信息，此时依赖 -sysname 解析已保存的连接。
fn connection_argument(params: &SapLoginParams) -> Result<Option<String>, SapAutomationError> {
    if !params.explicit_route && !params.connection_id.is_empty() {
        return Ok(Some(format!("-sysname={}", params.connection_id)));
    }
    if params.explicit_route {
        let usable = match params.connection_type.as_str() {
            "direct" => !params.app_server.trim().is_empty() && !params.system_number.trim().is_empty(),
            "load_balancing" => !params.message_server.trim().is_empty() && !params.logon_group.trim().is_empty(),
            _ => false,
        };
        if !usable {
            return Err(SapAutomationError::MissingExplicitRoute);
        }
    }
    Ok(build_gui_route(params).map(|value| format!("-gui={value}")))
}

fn build_gui_route(params: &SapLoginParams) -> Option<String> {
    let mut gui_value = String::new();

    // SAProuter 前缀
    if !params.saprouter.is_empty() {
        gui_value.push_str(&params.saprouter);
        gui_value.push(' ');
    }

    let conn_type = params.connection_type.as_str();
    let mut has_route = false;

    if conn_type == "load_balancing" && !params.message_server.is_empty() {
        // 负载均衡端口推断：
        // 优先 /M/<ms>/S/<port>/G/<group>（有端口）
        // 其次 /R/<SID>/M/<ms>/G/<group>（有 SID）
        // 最后 /M/<ms>/G/<group>（无端口无 SID）
        if !params.message_server_port.is_empty() {
            gui_value.push_str(&format!(
                "/M/{}/S/{}/G/{}",
                params.message_server, params.message_server_port, params.logon_group
            ));
        } else if !params.system_id.is_empty() {
            gui_value.push_str(&format!(
                "/R/{}/M/{}/G/{}",
                params.system_id, params.message_server, params.logon_group
            ));
        } else {
            gui_value.push_str(&format!(
                "/M/{}/G/{}",
                params.message_server, params.logon_group
            ));
        }
        has_route = true;
    } else if conn_type == "load_balancing" && !params.system_id.is_empty() {
        // 负载均衡但无消息服务器，用 SID + group
        gui_value.push_str(&format!("/R/{}/G/{}", params.system_id, params.logon_group));
        has_route = true;
    } else if !params.app_server.is_empty() {
        // 直连: <app_server> <instance>
        gui_value.push_str(&params.app_server);
        if !params.system_number.is_empty() {
            gui_value.push(' ');
            gui_value.push_str(&params.system_number);
        }
        has_route = true;
    }

    if !has_route {
        return None;
    }

    // SNC 无 SSO: 追加 /SUPPORTBIT_ON=NEED_STDDYNPRO
    if params.snc_enabled && !params.snc_sso {
        gui_value.push_str(" /SUPPORTBIT_ON=NEED_STDDYNPRO");
    }

    Some(gui_value)
}

#[cfg(windows)]
fn sap_installation_candidates(exe_name: &str) -> Vec<std::path::PathBuf> {
    use std::path::PathBuf;
    use winreg::{RegKey, enums::*};

    let mut candidates = Vec::new();
    let other_exe = if exe_name == "sapshcut.exe" {
        "saplogon.exe"
    } else {
        "sapshcut.exe"
    };
    // App Paths 可定位安装在任意盘符的 GUI。有些安装只注册其中一个启动程序。
    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        let root = RegKey::predef(hive);
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            for registered_exe in [exe_name, other_exe] {
                let key_path = format!(
                    r"Software\Microsoft\Windows\CurrentVersion\App Paths\{registered_exe}"
                );
                if let Ok(key) = root.open_subkey_with_flags(key_path, KEY_READ | view) {
                    if let Ok(value) = key.get_value::<String, _>("") {
                        if let Some(path) = app_path_candidate(&value, registered_exe, exe_name) {
                            candidates.push(path);
                        }
                    }
                }
            }
        }
    }

    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
        for registry_path in [
            r"Software\SAP\SAPLogon",
            r"Software\SAP\SAPGUI",
            r"Software\SAP\SAP Frontend",
            r"Software\SAP\SAP Shared",
        ] {
            if let Ok(key) = hklm.open_subkey_with_flags(registry_path, KEY_READ | view) {
                for field in [
                    "Path",
                    "InstallPath",
                    "SapGuiPath",
                    "ExePath",
                    "SAPGUIReleaseDirectory",
                ] {
                    if let Ok(value) = key.get_value::<String, _>(field) {
                        let location = PathBuf::from(value.trim().trim_matches('"'));
                        if !location.is_absolute() {
                            continue;
                        }
                        let dir = if location
                            .extension()
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
                        {
                            location.parent().unwrap_or(&location)
                        } else {
                            &location
                        };
                        candidates.push(dir.join(exe_name));
                    }
                }
            }
        }
    }
    for variable in [
        "ProgramW6432",
        "ProgramFiles",
        "ProgramFiles(x86)",
        "PUBLIC",
    ] {
        if let Some(value) = std::env::var_os(variable) {
            let program_dir = PathBuf::from(value);
            for subdir in [r"SAP\FrontEnd\SAPgui", r"SAP\SAPGUI", r"SAP\FrontEnd"] {
                candidates.push(program_dir.join(subdir).join(exe_name));
            }
        }
    }
    candidates
}

#[cfg(windows)]
fn app_path_candidate(
    value: &str,
    registered_exe: &str,
    exe_name: &str,
) -> Option<std::path::PathBuf> {
    // App Paths 的默认值是 EXE 的完整路径，也可能含 %ProgramFiles% 等变量。
    let mut parts = value.trim().trim_matches('"').split('%');
    let mut expanded = parts.next()?.to_owned();
    while let Some(name) = parts.next() {
        let suffix = parts.next()?;
        expanded.push_str(&std::env::var(name).ok()?);
        expanded.push_str(suffix);
    }
    let path = Path::new(&expanded);
    if !path.is_absolute() || !path.file_name()?.eq_ignore_ascii_case(registered_exe) {
        return None;
    }
    Some(path.with_file_name(exe_name))
}

/// 查找 SAP 可执行文件（公共逻辑）
#[cfg(windows)]
fn find_sap_executable(exe_name: &str) -> Result<String, SapAutomationError> {
    let search_path = std::env::var_os("PATH").unwrap_or_default();
    sap_installation_candidates(exe_name)
        .into_iter()
        .chain(std::env::split_paths(&search_path).map(|dir| dir.join(exe_name)))
        .find(|path| path.is_absolute() && path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
        .ok_or(SapAutomationError::NotFound)
}

/// 查找 SAP Logon 可执行文件
#[cfg(target_os = "windows")]
fn find_saplogon() -> Result<String, SapAutomationError> {
    find_sap_executable("saplogon.exe")
}

/// 查找 sapshcut.exe（SAP 命令行自动登录工具）
#[cfg(target_os = "windows")]
pub(crate) fn find_sapshcut() -> Result<String, SapAutomationError> {
    find_sap_executable("sapshcut.exe")
}

#[cfg(not(target_os = "windows"))]
fn find_saplogon() -> Result<String, SapAutomationError> {
    Err(SapAutomationError::NotFound)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn find_sapshcut() -> Result<String, SapAutomationError> {
    Err(SapAutomationError::NotFound)
}

#[cfg(test)]
mod tests {
    use super::{quote_value_part, resolve_custom_path};

    #[test]
    fn configured_launcher_uses_the_requested_exe_from_the_install_directory() {
        let dir = std::env::temp_dir().join(format!("slm-gui-path-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let logon = dir.join("saplogon.exe");
        let shortcut = dir.join("sapshcut.exe");
        let unrelated = dir.join("unrelated.exe");
        std::fs::File::create(&logon).unwrap();
        std::fs::File::create(&unrelated).unwrap();
        let without_shortcut = resolve_custom_path(logon.to_str(), "sapshcut.exe");

        std::fs::File::create(&shortcut).unwrap();
        let from_legacy = resolve_custom_path(logon.to_str(), "sapshcut.exe");
        let from_directory = resolve_custom_path(dir.to_str(), "sapshcut.exe");
        let open_list = resolve_custom_path(shortcut.to_str(), "saplogon.exe");
        let from_unrelated = resolve_custom_path(unrelated.to_str(), "sapshcut.exe");
        for file in [&logon, &shortcut, &unrelated] {
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(dir).unwrap();

        assert_eq!(without_shortcut, None);
        assert_eq!(from_legacy.as_deref(), shortcut.to_str());
        assert_eq!(from_directory.as_deref(), shortcut.to_str());
        assert_eq!(open_list.as_deref(), logon.to_str());
        assert_eq!(from_unrelated, None);
    }

    #[cfg(windows)]
    #[test]
    fn app_paths_can_find_sapshcut_from_a_d_drive_saplogon_registration() {
        let registered = r#""D:\SAP Front End\SAPgui\saplogon.exe""#;
        let candidate = super::app_path_candidate(registered, "saplogon.exe", "sapshcut.exe");
        assert_eq!(
            candidate,
            Some(std::path::PathBuf::from(r"D:\SAP Front End\SAPgui\sapshcut.exe"))
        );
        assert!(super::app_path_candidate("saplogon.exe", "saplogon.exe", "sapshcut.exe").is_none());
    }

    #[test]
    fn wraps_only_value_part_when_spaces_present() {
        // 键留在引号外，sapshcut 才能按 -key= 前缀识别参数
        assert_eq!(
            quote_value_part("-command=ZMM_TEST REPORT"),
            "-command=\"ZMM_TEST REPORT\""
        );
    }

    #[test]
    fn escapes_quotes_and_backslashes_in_value() {
        // CRT 语义：\" → 字面引号；\\ → 字面反斜杠；值尾 \ 必须双写，
        // 否则 \" 被解析为字面引号导致引号不闭合、吞掉后续参数
        assert_eq!(quote_value_part("-pw=a\"b"), "-pw=\"a\\\"b\"");
        assert_eq!(quote_value_part("-pw=ab c\\"), "-pw=\"ab c\\\\\"");
        assert_eq!(quote_value_part("-pw=a\\\"b"), "-pw=\"a\\\\\\\"b\"");
    }

    #[test]
    fn leaves_plain_values_untouched() {
        assert_eq!(quote_value_part("-client=100"), "-client=100");
        assert_eq!(quote_value_part("-pw=s3cret"), "-pw=s3cret");
    }
}
