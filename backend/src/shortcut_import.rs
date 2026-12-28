//! Imports SAP connection details without running the shortcut.
use crate::commands::{CmdResult, CommandError};
use crate::models::{Credential, StoreData};
use std::sync::Mutex;
use std::{os::windows::ffi::OsStrExt, path::Path};
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED, STGM_READ,
};
use windows::Win32::UI::Shell::{CommandLineToArgvW, IShellLinkW, ShellLink};
use zeroize::{Zeroize, Zeroizing};

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Arguments(*mut PWSTR, usize);
impl Arguments {
    fn as_slice(&self) -> &[PWSTR] {
        // CommandLineToArgvW returns this many pointers into its allocation.
        unsafe { std::slice::from_raw_parts(self.0, self.1) }
    }
}
impl Drop for Arguments {
    fn drop(&mut self) {
        // Clear parsed argument strings before freeing the Windows allocation.
        for arg in self.as_slice() {
            unsafe { std::slice::from_raw_parts_mut(arg.0, arg.len()).zeroize() };
        }
        let _ = unsafe { LocalFree(Some(HLOCAL(self.0.cast()))) };
    }
}

pub fn read_shortcut(file: &Path) -> Result<Credential, String> {
    if !file
        .extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| ext.eq_ignore_ascii_case("lnk"))
    {
        return Err("请选择 Windows .lnk 快捷方式。".into());
    }
    let file_name: Vec<u16> = file.as_os_str().encode_wide().chain([0]).collect();
    let mut target = vec![0u16; 32768];
    let mut raw = Zeroizing::new(vec![0u16; 32768]);
    // Read shell-link metadata without calling Resolve or executing the target.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(|_| "无法初始化 Windows 快捷方式读取。")?;
        let _apartment = Apartment;
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)
            .map_err(|_| "无法打开 Windows 快捷方式。")?;
        let persist: IPersistFile = link.cast().map_err(|_| "快捷方式格式无法读取。")?;
        persist
            .Load(PCWSTR(file_name.as_ptr()), STGM_READ)
            .map_err(|_| "无法读取快捷方式文件。")?;
        link.GetPath(&mut target, std::ptr::null_mut(), 0)
            .map_err(|_| "无法读取快捷方式目标。")?;
        let target = String::from_utf16_lossy(
            &target[..target
                .iter()
                .position(|&ch| ch == 0)
                .unwrap_or(target.len())],
        );
        if !Path::new(&target)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("sapshcut.exe"))
        {
            return Err("该快捷方式未指向 sapshcut.exe。".into());
        }
        link.GetArguments(&mut raw)
            .map_err(|_| "无法读取快捷方式参数。")?;
    }
    let end = raw
        .iter()
        .position(|&ch| ch == 0)
        .ok_or("快捷方式参数过长。")?;
    parse_arguments(&raw[..=end])
}

fn parse_arguments(raw: &[u16]) -> Result<Credential, String> {
    let mut command = Zeroizing::new(Vec::with_capacity(raw.len() + 14));
    command.extend("sapshcut.exe ".encode_utf16());
    command.extend_from_slice(raw);
    let mut count = 0;
    let ptr = unsafe { CommandLineToArgvW(PCWSTR(command.as_ptr()), &mut count) };
    if ptr.is_null() {
        return Err("无法读取快捷方式参数。".into());
    }
    let args = Arguments(ptr, count as usize);
    let mut draft = Credential::default();
    for arg in args.as_slice().iter().skip(1) {
        let units = unsafe { arg.as_wide() };
        let Some(separator) = units.iter().position(|&c| c == u16::from(b'=')) else {
            continue;
        };
        let flag = &units[..separator];
        let matches = |key: &str| {
            flag.len() == key.len()
                && flag
                    .iter()
                    .zip(key.bytes())
                    .all(|(&a, b)| u8::try_from(a).is_ok_and(|a| a.eq_ignore_ascii_case(&b)))
        };
        let field = if matches("-system") {
            &mut draft.system_id
        } else if matches("-client") {
            &mut draft.client
        } else if matches("-user") {
            &mut draft.username
        } else if matches("-language") {
            &mut draft.language
        } else if matches("-sysname") {
            &mut draft.connection_id
        } else {
            continue;
        };
        *field = String::from_utf16_lossy(&units[separator + 1..]);
    }
    draft.system_id = draft.system_id.trim().to_owned();
    draft.username = draft.username.trim().to_owned();
    draft.connection_id = draft.connection_id.trim().to_owned();
    draft.client = draft.client.trim().to_owned();
    if draft.system_id.is_empty() || draft.username.is_empty() {
        return Err("快捷方式缺少系统标识或用户名。".into());
    }
    draft.language = match draft.language.to_ascii_uppercase().as_str() {
        "1" | "ZH" | "" => "ZH".into(),
        "E" | "EN" => "EN".into(),
        "J" | "JA" => "JA".into(),
        _ => draft.language.to_ascii_uppercase(),
    };
    Ok(draft)
}

pub fn valid_client(value: &str) -> bool {
    value.len() == 3 && value.bytes().all(|digit| digit.is_ascii_digit())
}

/// A shortcut identifies the Logon entry, system, client and account.
/// Import adds a draft only. Existing targets and their saved credentials are never merged.
pub fn same_account(candidate: &Credential, existing: &Credential) -> bool {
    let same_logon_entry = candidate
        .connection_id
        .trim()
        .eq_ignore_ascii_case(existing.connection_id.trim());
    let same_uuid =
        !candidate.uuid.is_empty() && candidate.uuid.eq_ignore_ascii_case(&existing.uuid);
    (same_logon_entry || same_uuid)
        && candidate
            .system_id
            .eq_ignore_ascii_case(&existing.system_id)
        && candidate.client == existing.client
        && candidate.username.eq_ignore_ascii_case(&existing.username)
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ShortcutImportResult {
    pub added: usize,
    pub duplicates: usize,
}

fn prepare_import(
    store: &mut StoreData,
    candidates: Vec<Credential>,
) -> CmdResult<ShortcutImportResult> {
    if candidates.iter().any(|entry| {
        entry.connection_id.trim().is_empty()
            || entry.system_id.trim().is_empty()
            || entry.username.trim().is_empty()
            || !valid_client(&entry.client)
            || entry.language.trim().is_empty()
    }) {
        return Err(CommandError::InvalidInput(
            "请补齐所选连接的系统、集团、账号和语言。".into(),
        ));
    }
    let default_group = crate::storage::get_default_group_id(store);
    let mut result = ShortcutImportResult::default();
    for source in candidates {
        if store
            .credentials
            .iter()
            .any(|existing| same_account(&source, existing))
        {
            result.duplicates += 1;
            continue;
        }
        // Only fields explicitly permitted for shortcut import cross the storage boundary.
        let now = chrono::Utc::now();
        let entry = Credential {
            id: uuid::Uuid::new_v4().to_string(),
            connection_id: source.connection_id,
            display_name: source.display_name,
            system_id: source.system_id,
            client: source.client,
            username: source.username,
            language: source.language,
            connection_type: source.connection_type,
            app_server: source.app_server,
            system_number: source.system_number,
            message_server: source.message_server,
            message_server_port: source.message_server_port,
            logon_group: source.logon_group,
            saprouter: source.saprouter,
            uuid: source.uuid,
            snc_enabled: source.snc_enabled,
            snc_name: source.snc_name,
            snc_qop: source.snc_qop,
            group_id: default_group.clone(),
            created_at: now,
            updated_at: now,
            ..Credential::default()
        };
        if let Some(group_id) = &default_group {
            crate::storage::add_credential_to_group(store, &entry.id, group_id)?;
        }
        store.credentials.push(entry);
        result.added += 1;
    }
    Ok(result)
}

pub fn import_shortcuts(
    store: &Mutex<StoreData>,
    candidates: Vec<Credential>,
) -> CmdResult<ShortcutImportResult> {
    let mut guard = store
        .lock()
        .map_err(|_| CommandError::Other("连接库暂不可用。".into()))?;
    let mut next = guard.clone();
    let result = prepare_import(&mut next, candidates)?;
    if result.added > 0 {
        crate::storage::save_store(&next)?;
        *guard = next;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_quoted_fields_without_importing_password_or_actions() {
        let raw: Vec<u16> = r#"-SYSTEM=ABC -client=030 -user=DEMO -language=1 -sysname="Demo DEV" -pw="fake secret" -command=SE80"#.encode_utf16().chain([0]).collect();
        let draft = parse_arguments(&raw).unwrap();
        assert_eq!(draft.system_id, "ABC");
        assert_eq!(draft.client, "030");
        assert_eq!(draft.username, "DEMO");
        assert_eq!(draft.language, "ZH");
        assert_eq!(draft.connection_id, "Demo DEV");
        assert!(draft.password.is_empty());
        assert!(draft.post_login_action.is_none());
    }
    #[test]
    fn reads_synthetic_shell_link_files_with_missing_client_and_invalid_target() {
        use std::fs::{self, OpenOptions};

        struct Fixture(std::path::PathBuf);
        impl Drop for Fixture {
            fn drop(&mut self) {
                for name in [
                    "sapshcut.exe",
                    "other.exe",
                    "ok.lnk",
                    "missing.lnk",
                    "other.lnk",
                ] {
                    let _ = fs::remove_file(self.0.join(name));
                }
                let _ = fs::remove_dir(&self.0);
            }
        }
        fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
            value.encode_wide().chain([0]).collect()
        }
        fn write_link(file: &Path, target: &Path, options: &str) -> windows::core::Result<()> {
            let file = wide(file.as_os_str());
            let target = wide(target.as_os_str());
            let options: Vec<u16> = options.encode_utf16().chain([0]).collect();
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let _apartment = Apartment;
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                link.SetPath(PCWSTR(target.as_ptr()))?;
                link.SetArguments(PCWSTR(options.as_ptr()))?;
                let file_writer: IPersistFile = link.cast()?;
                file_writer.Save(PCWSTR(file.as_ptr()), false)
            }
        }

        let from = std::env::current_exe().unwrap();
        let path = from
            .parent()
            .unwrap()
            .join(format!("shortcut-fixture-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        let fixture = Fixture(path);
        let shortcut = fixture.0.join("sapshcut.exe");
        let invalid = fixture.0.join("other.exe");
        for executable in [&shortcut, &invalid] {
            OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(executable)
                .unwrap();
        }
        let ok = fixture.0.join("ok.lnk");
        let missing = fixture.0.join("missing.lnk");
        let other = fixture.0.join("other.lnk");
        write_link(
            &ok,
            &shortcut,
            "-system=DEV -client=030 -user=DEMO -pw=SAMPLE",
        )
        .unwrap();
        write_link(&missing, &shortcut, "-system=DEV -user=DEMO").unwrap();
        write_link(&other, &invalid, "-system=DEV -client=030 -user=DEMO").unwrap();
        let draft = read_shortcut(&ok).unwrap();
        assert_eq!(draft.client, "030");
        assert!(draft.password.is_empty());
        assert!(read_shortcut(&missing).unwrap().client.is_empty());
        assert!(read_shortcut(&other).is_err());
    }

    #[test]
    fn missing_client_is_kept_for_preview_editing() {
        let raw: Vec<u16> = "-system=DEV -user=DEMO".encode_utf16().chain([0]).collect();
        let draft = parse_arguments(&raw).unwrap();
        assert!(draft.client.is_empty());
        assert!(!valid_client(&draft.client));
        assert!(valid_client("000"));
    }

    #[test]
    fn batch_import_retains_existing_entries_and_drops_secret_and_action_fields() {
        let mut store = crate::storage::create_empty_store();
        let saved = Credential {
            id: "existing".into(),
            connection_id: "ERP DEV".into(),
            system_id: "DEV".into(),
            client: "030".into(),
            username: "SAMPLE".into(),
            language: "ZH".into(),
            encrypted_password: "opaque saved value".into(),
            ..Credential::default()
        };
        let new = Credential {
            username: "SECOND".into(),
            password: "ignored sample".into(),
            script_path: Some("not-imported.vbs".into()),
            post_login_action: Some("SE80".into()),
            ..saved.clone()
        };
        store.credentials.push(saved.clone());
        let result = prepare_import(&mut store, vec![saved.clone(), new.clone(), new]).unwrap();
        assert_eq!(
            result,
            ShortcutImportResult {
                added: 1,
                duplicates: 2
            }
        );
        assert_eq!(store.credentials[0].id, "existing");
        assert_eq!(
            store.credentials[0].encrypted_password,
            saved.encrypted_password
        );
        let added = &store.credentials[1];
        assert_eq!(added.client, "030");
        assert!(added.password.is_empty());
        assert!(added.encrypted_password.is_empty());
        assert!(added.post_login_action.is_none());
        assert!(added.script_path.is_none());
    }

    #[test]
    fn invalid_client_prevents_any_mutation_of_the_working_copy() {
        let mut store = crate::storage::create_empty_store();
        let valid = Credential {
            connection_id: "ERP DEV".into(),
            system_id: "DEV".into(),
            client: "000".into(),
            username: "SAMPLE".into(),
            language: "ZH".into(),
            ..Credential::default()
        };
        let invalid = Credential {
            client: "00".into(),
            ..valid.clone()
        };
        assert!(prepare_import(&mut store, vec![valid, invalid]).is_err());
        assert!(store.credentials.is_empty());
    }
}
