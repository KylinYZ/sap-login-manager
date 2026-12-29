use crate::commands::{CmdResult, CommandError};
use crate::crypto::KDF_VERSION_LATEST;
use crate::models::StoreData;
use crate::storage;
use std::sync::Mutex;

/// v5 Should #3：本文件所有写路径统一「工作副本 → 落盘成功 → 提交到 guard」。
/// storage 层的 set/change/migrate 内部就会调用 `save_store(&副本)`；只有保存
/// 成功才把副本写回全局 guard，磁盘满 / EDR 占用时内存与磁盘不会分叉。
pub fn set_master_password(store: &Mutex<StoreData>, password: &str) -> CmdResult<()> {
    let mut guard = store
        .lock()
        .map_err(|e| CommandError::Other(e.to_string()))?;
    let mut s = guard.clone();
    storage::set_master_password(&mut s, password)?;
    *guard = s;
    Ok(())
}

pub fn verify_master_password(store: &Mutex<StoreData>, password: &str) -> CmdResult<bool> {
    let mut guard = store
        .lock()
        .map_err(|e| CommandError::Other(e.to_string()))?;
    let mut s = guard.clone();
    let verified = storage::verify_master_password(&s, password)?;
    // 验证成功后，若使用旧版密钥派生或旧版加密算法则自动迁移到最新版（Argon2id + GCM）
    if verified && (s.key_derivation_version < KDF_VERSION_LATEST || s.encryption_version == 0) {
        storage::migrate_key_derivation(&mut s, password)?;
        *guard = s;
    }
    Ok(verified)
}

pub fn change_master_password(
    store: &Mutex<StoreData>,
    old_password: &str,
    new_password: &str,
) -> CmdResult<()> {
    let mut guard = store
        .lock()
        .map_err(|e| CommandError::Other(e.to_string()))?;
    #[cfg(windows)]
    if auto_unlock_path().try_exists()? {
        if !storage::verify_master_password(&guard, old_password)? {
            return Err(CommandError::BadMasterPassword);
        }
        clear_auto_unlock()?;
    }
    storage::change_master_password(&mut guard, old_password, new_password)?;
    Ok(())
}

pub fn is_password_set(store: &Mutex<StoreData>) -> CmdResult<bool> {
    let s = store
        .lock()
        .map_err(|e| CommandError::Other(e.to_string()))?;
    Ok(storage::is_password_set(&s))
}

#[cfg(windows)]
fn auto_unlock_path() -> std::path::PathBuf {
    storage::app_data_dir().join("auto-unlock.dat")
}

#[cfg(windows)]
pub fn auto_unlock_enabled() -> bool {
    auto_unlock_path().is_file()
}

#[cfg(windows)]
pub fn set_auto_unlock(store: &Mutex<StoreData>, master: Option<&str>) -> CmdResult<()> {
    let guard = store.lock().map_err(|e| CommandError::Other(e.to_string()))?;
    set_auto_unlock_at(&guard, &auto_unlock_path(), master)
}

#[cfg(windows)]
fn set_auto_unlock_at(store: &StoreData, path: &std::path::Path, master: Option<&str>) -> CmdResult<()> {
    use std::{fs, io::Write};
    let Some(master) = master else {
        return remove_auto_unlock(path);
    };
    if storage::is_write_blocked() {
        return Err(storage::StorageError::WritesBlockedAfterInitFailure.into());
    }
    if !storage::verify_master_password(store, master)? {
        return Err(CommandError::BadMasterPassword);
    }
    let protected = crate::dpapi::encrypt(master).map_err(|e| CommandError::Other(e.to_string()))?;
    let temporary = path.with_extension("tmp");
    let result = (|| -> std::io::Result<()> {
        let mut file = fs::File::create(&temporary)?;
        file.write_all(protected.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(temporary);
    }
    Ok(result?)
}

#[cfg(windows)]
fn clear_auto_unlock() -> CmdResult<()> {
    remove_auto_unlock(&auto_unlock_path())
}

#[cfg(windows)]
fn remove_auto_unlock(path: &std::path::Path) -> CmdResult<()> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(windows)]
pub fn try_auto_unlock(store: &Mutex<StoreData>) -> CmdResult<Option<zeroize::Zeroizing<String>>> {
    try_auto_unlock_at(store, &auto_unlock_path())
}

#[cfg(windows)]
fn try_auto_unlock_at(
    store: &Mutex<StoreData>,
    path: &std::path::Path,
) -> CmdResult<Option<zeroize::Zeroizing<String>>> {
    if storage::is_write_blocked() {
        return Ok(None);
    }
    let protected = match std::fs::read_to_string(path) {
        Ok(protected) => protected,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let master = zeroize::Zeroizing::new(
        crate::dpapi::decrypt(&protected).map_err(|_| CommandError::BadMasterPassword)?,
    );
    if !verify_master_password(store, master.as_str())? {
        return Err(CommandError::BadMasterPassword);
    }
    Ok(Some(master))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;

    #[test]
    fn windows_auto_unlock_requires_opt_in_and_matches_the_current_vault() {
        let dir = std::env::temp_dir().join(format!("sap-auto-unlock-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let cleanup = Cleanup(dir);
        let path = cleanup.0.join("auto-unlock.dat");
        let mut data = storage::create_empty_store();
        let fixture = "自动解锁-fixture";
        data.master_password_hash = crate::crypto::hash_password(fixture, &data.salt, data.key_derivation_version).unwrap();
        let store = Mutex::new(data);
        assert!(try_auto_unlock_at(&store, &path).unwrap().is_none());
        {
            let data = store.lock().unwrap();
            assert!(set_auto_unlock_at(&data, &path, Some("incorrect")).is_err());
            assert!(!path.exists());
            set_auto_unlock_at(&data, &path, Some(fixture)).unwrap();
        }
        assert!(!std::fs::read_to_string(&path).unwrap().contains(fixture));
        assert_eq!(try_auto_unlock_at(&store, &path).unwrap().unwrap().as_str(), fixture);
        std::fs::write(&path, "invalid").unwrap();
        assert!(matches!(try_auto_unlock_at(&store, &path), Err(CommandError::BadMasterPassword)));
        set_auto_unlock_at(&store.lock().unwrap(), &path, None).unwrap();
        assert!(try_auto_unlock_at(&store, &path).unwrap().is_none());
    }
}
