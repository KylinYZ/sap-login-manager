#![windows_subsystem = "windows"]

// Share the launcher without pulling the modern UI or the full credential store into this build.
#[allow(dead_code)]
#[path = "../../../backend/src/sap_automation.rs"]
mod sap_automation;

use sap_automation::{
    installed_gui_launchers, login_to_sap, validate_gui_launcher, SapLoginParams,
};
use std::{
    io,
    mem::size_of,
    ptr::{null, null_mut},
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Controls::Dialogs::*;
use windows_sys::Win32::UI::Controls::EM_SETLIMITTEXT;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::UI::WindowsAndMessaging::*;
use zeroize::Zeroizing;

const PATH: i32 = 101;
const BROWSE: i32 = 102;
const CONNECTION: i32 = 103;
const SYSTEM: i32 = 104;
const CLIENT: i32 = 105;
const USER: i32 = 106;
const PASSWORD: i32 = 107;
const LANGUAGE: i32 = 108;

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

// Dialog units use the configured dialog font and support native tab order and keyboard navigation.
// Store the serialized template in DWORD-aligned memory as required by DialogBoxIndirectParamW.
fn dialog_template() -> Vec<u32> {
    let mut words = Vec::new();
    let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | DS_MODALFRAME as u32 | DS_SETFONT as u32;
    words.extend([
        style as u16,
        (style >> 16) as u16,
        0,
        0,
        18,
        0,
        0,
        308,
        185,
        0,
        0,
    ]);
    words.extend(wide("SAP 登录管理器 · Win7 测试版"));
    words.push(9);
    words.extend(wide("MS Shell Dlg"));

    let mut item = |id: i32, class: u16, style: u32, rect: [u16; 4], caption: &str| {
        if words.len() % 2 != 0 {
            words.push(0);
        }
        let style = WS_CHILD | WS_VISIBLE | style;
        words.extend([style as u16, (style >> 16) as u16, 0, 0]);
        words.extend(rect);
        words.extend([id as u16, 0xffff, class]);
        words.extend(wide(caption));
        words.push(0);
    };
    let edit = WS_TABSTOP | WS_BORDER | ES_AUTOHSCROLL as u32 | ES_LEFT as u32;
    item(
        -1,
        0x82,
        0,
        [10, 9, 287, 12],
        "请使用已在 SAP Logon 中验证的测试连接。",
    );
    item(-1, 0x82, 0, [10, 30, 62, 10], "SAP GUI(&G)");
    item(PATH, 0x81, edit, [74, 27, 168, 14], "");
    item(BROWSE, 0x80, WS_TABSTOP, [246, 27, 52, 14], "浏览(&B)…");
    for (id, y, label) in [
        (CONNECTION, 48, "连接名称(&N)"),
        (SYSTEM, 67, "系统标识(&S)"),
        (CLIENT, 86, "集团(&C)"),
        (USER, 105, "用户名(&U)"),
        (PASSWORD, 124, "密码(&P)"),
        (LANGUAGE, 143, "登录语言(&L)"),
    ] {
        item(-1, 0x82, 0, [10, y + 3, 62, 10], label);
        let style = if id == PASSWORD {
            edit | ES_PASSWORD as u32
        } else {
            edit
        };
        item(id, 0x81, style, [74, y, 224, 14], "");
    }
    item(
        IDOK,
        0x80,
        WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
        [186, 165, 52, 14],
        "登录",
    );
    item(IDCANCEL, 0x80, WS_TABSTOP, [246, 165, 52, 14], "关闭");
    if words.len() % 2 != 0 {
        words.push(0);
    }
    words
        .chunks_exact(2)
        .map(|pair| u32::from(pair[0]) | (u32::from(pair[1]) << 16))
        .collect()
}

unsafe fn message(dialog: HWND, body: &str, flags: MESSAGEBOX_STYLE) {
    MessageBoxW(
        dialog,
        wide(body).as_ptr(),
        wide("SAP 登录管理器").as_ptr(),
        flags,
    );
}

unsafe fn read_field(dialog: HWND, id: i32) -> Zeroizing<String> {
    let control = GetDlgItem(dialog, id);
    let len = GetWindowTextLengthW(control);
    let mut buffer = Zeroizing::new(vec![0; len as usize + 1]);
    let used = GetWindowTextW(control, buffer.as_mut_ptr(), len + 1) as usize;
    Zeroizing::new(String::from_utf16_lossy(&buffer[..used]))
}

unsafe fn choose_launcher(dialog: HWND) {
    let mut file = vec![0u16; 1024];
    let filter = wide("SAP Shortcut (sapshcut.exe)\0sapshcut.exe\0");
    let title = wide("选择 SAP GUI 安装目录中的 sapshcut.exe");
    let mut request = OPENFILENAMEW {
        lStructSize: size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: dialog,
        lpstrFilter: filter.as_ptr(),
        lpstrFile: file.as_mut_ptr(),
        nMaxFile: file.len() as u32,
        lpstrTitle: title.as_ptr(),
        Flags: OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_DONTADDTORECENT,
        ..std::mem::zeroed()
    };
    if GetOpenFileNameW(&mut request) != 0 {
        SetDlgItemTextW(dialog, PATH, file.as_ptr());
    } else {
        let error = CommDlgExtendedError();
        if error != 0 {
            message(
                dialog,
                &format!(
                    "无法打开文件选择窗口（错误 {error:#x}）。请手工填写 sapshcut.exe 的完整路径。"
                ),
                MB_ICONERROR,
            );
        }
    }
}

unsafe fn submit(dialog: HWND) -> Result<(), (i32, String)> {
    let path = read_field(dialog, PATH);
    validate_gui_launcher(&path).map_err(|_| {
        (
            PATH,
            "请选择有效的 sapshcut.exe。该文件须与 sapgui.exe 位于同一安装目录。".into(),
        )
    })?;
    let required = |id, label| {
        let value = read_field(dialog, id);
        if value.trim().is_empty() {
            Err((id, format!("请填写{label}。")))
        } else {
            Ok(value.trim().to_owned())
        }
    };
    let connection_id = required(CONNECTION, " SAP Logon 连接名称")?;
    let system_id = required(SYSTEM, "系统标识")?;
    if system_id.len() != 3 || !system_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err((SYSTEM, "系统标识须为 3 位英文字母或数字。".into()));
    }
    let client = required(CLIENT, "集团")?;
    if client.len() != 3 || !client.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err((CLIENT, "集团须为 3 位数字，例如 100。".into()));
    }
    let username = required(USER, "用户名")?;
    let password = read_field(dialog, PASSWORD);
    if password.is_empty() {
        return Err((PASSWORD, "请输入测试账号的密码。".into()));
    }
    let mut params = SapLoginParams {
        connection_id,
        explicit_route: false,
        client,
        username,
        password: password.to_string(),
        language: read_field(dialog, LANGUAGE).trim().to_owned(),
        connection_type: String::new(),
        system_id,
        app_server: String::new(),
        system_number: String::new(),
        message_server: String::new(),
        message_server_port: String::new(),
        logon_group: String::new(),
        saprouter: String::new(),
        uuid: String::new(),
        snc_enabled: false,
        snc_name: String::new(),
        snc_qop: String::new(),
        snc_sso: false,
        post_login_action: None,
        post_login_action_type: None,
        custom_sap_path: None,
        bound_sap_gui_path: Some(path.trim().to_owned()),
    };
    let result = login_to_sap(&params);
    zeroize::Zeroize::zeroize(&mut params.password);
    result.map_err(|error| {
        (
            IDOK,
            format!("{error}\n请检查安装路径和 SAP Logon 连接后重试。"),
        )
    })
}

unsafe extern "system" fn dialog_proc(dialog: HWND, msg: u32, wparam: WPARAM, _: LPARAM) -> isize {
    match msg {
        WM_INITDIALOG => {
            for (id, limit) in [
                (PATH, 1023),
                (CONNECTION, 255),
                (SYSTEM, 12),
                (CLIENT, 12),
                (USER, 128),
                (PASSWORD, 256),
                (LANGUAGE, 12),
            ] {
                SendDlgItemMessageW(dialog, id, EM_SETLIMITTEXT, limit, 0);
            }
            if let Some(path) = installed_gui_launchers().first() {
                SetDlgItemTextW(dialog, PATH, wide(&path.to_string_lossy()).as_ptr());
                SetFocus(GetDlgItem(dialog, CONNECTION));
                return 0;
            }
            1
        }
        WM_COMMAND if (wparam >> 16) == 0 => {
            match (wparam & 0xffff) as i32 {
                BROWSE => choose_launcher(dialog),
                IDOK => match submit(dialog) {
                    Ok(()) => {
                        SetDlgItemTextW(dialog, PASSWORD, [0u16].as_ptr());
                        message(dialog, "已启动 SAP GUI。请在 SAP 窗口确认是否进入预期系统和集团，再决定是否重新提交。", MB_ICONINFORMATION);
                        SetFocus(GetDlgItem(dialog, PASSWORD));
                    }
                    Err((field, error)) => {
                        message(dialog, &error, MB_ICONERROR);
                        SetFocus(GetDlgItem(dialog, field));
                    }
                },
                IDCANCEL => {
                    EndDialog(dialog, 0);
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            EndDialog(dialog, 0);
            1
        }
        _ => 0,
    }
}

fn main() {
    let template = dialog_template();
    unsafe {
        SetProcessDPIAware();
        let result = DialogBoxIndirectParamW(
            GetModuleHandleW(null()),
            template.as_ptr().cast(),
            null_mut(),
            Some(dialog_proc),
            0,
        );
        if result == -1 {
            let error = io::Error::last_os_error();
            message(
                null_mut(),
                &format!("无法打开测试窗口。{error}"),
                MB_ICONERROR,
            );
            std::process::exit(1);
        }
    }
}
