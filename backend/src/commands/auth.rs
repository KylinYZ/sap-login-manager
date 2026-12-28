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
    storage::change_master_password(&mut guard, old_password, new_password)?;
    Ok(())
}

pub fn is_password_set(store: &Mutex<StoreData>) -> CmdResult<bool> {
    let s = store
        .lock()
        .map_err(|e| CommandError::Other(e.to_string()))?;
    Ok(storage::is_password_set(&s))
}
