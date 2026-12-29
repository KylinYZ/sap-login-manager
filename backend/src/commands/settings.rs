use crate::commands::CmdResult;
use crate::models::{AppSettings, StoreData};
use crate::storage;
use std::sync::Mutex;

/// 锁中毒（持锁线程 panic 后）转为命令错误的统一写法
fn poisoned(e: impl std::fmt::Display) -> crate::commands::CommandError {
    crate::commands::CommandError::Other(format!("存储锁不可用: {e}"))
}

pub fn get_settings(store: &Mutex<StoreData>) -> CmdResult<AppSettings> {
    let s = store.lock().map_err(poisoned)?;
    Ok(s.settings.clone())
}

/// 在一次持锁操作中更新设置字段并持久化。
/// 注意：开机自启由 UI 层（app crate）负责同步 Windows 注册表，
/// 此处仅持久化设置。
pub fn update_settings(
    store: &Mutex<StoreData>,
    update: impl FnOnce(&mut AppSettings),
) -> CmdResult<()> {
    let mut s = store.lock().map_err(poisoned)?;
    let old = s.settings.clone();
    update(&mut s.settings);
    if s.settings.default_group != old.default_group {
        if let Err(e) = super::credentials::reject_archived_group(&s, Some(&s.settings.default_group)) {
            s.settings = old;
            return Err(e);
        }
    }
    // 持久化失败则回滚内存，避免内存/磁盘分叉
    if let Err(e) = storage::save_store(&s) {
        s.settings = old;
        return Err(e.into());
    }
    Ok(())
}

pub fn save_settings(store: &Mutex<StoreData>, settings: AppSettings) -> CmdResult<()> {
    update_settings(store, |current| *current = settings)
}
