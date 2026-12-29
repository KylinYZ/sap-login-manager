use crate::commands::{CmdResult, CommandError};
use crate::crypto::{decrypt, decrypt_gcm, derive_key};
use crate::models::{Credential, Group, PasswordRotation, PreviousPassword, StoreData};
use crate::storage;
use chrono::Utc;
use rand::seq::{IndexedRandom, SliceRandom};
use std::collections::HashMap;
use std::sync::Mutex;
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

const HISTORY_LIMIT: usize = 5;

/// 锁中毒（持锁线程 panic 后）转为命令错误的统一写法
fn poisoned(e: impl std::fmt::Display) -> CommandError {
    CommandError::Other(format!("存储锁不可用: {e}"))
}

/// 编辑保存时把「表单不管理」的字段从原凭据带回。
/// collect() 每次从零重建 Credential，缺了这几行会让一次编辑静默丢掉
/// 脚本指针 / 服务 UUID / 收藏排序 / 消息服务器端口 / 创建时间（v4 Must #1）。
fn preserve_unmanaged_fields(credential: &mut Credential, existing: &Credential) {
    credential.script_path = existing.script_path.clone();
    credential.script_storage_group = existing.script_storage_group.clone();
    credential.uuid = existing.uuid.clone();
    credential.config_id = existing.config_id.clone();
    credential.favorite_order = existing.favorite_order;
    credential.message_server_port = existing.message_server_port.clone();
    credential.created_at = existing.created_at;
}

/// 写入前校验主密码。派生密钥只依赖 密码+salt+version，与 hash 无关，
/// 写错密码当下不会报错，但改密后会话仍持旧密码时，新凭据重启后永远解不开
///（v4 Must #3）。校验把「静默写坏数据」变成可见的 BadMasterPassword。
fn ensure_master_password(store: &StoreData, password: &str) -> CmdResult<()> {
    if storage::verify_master_password(store, password)? {
        Ok(())
    } else {
        Err(CommandError::BadMasterPassword)
    }
}

pub fn get_credentials(store: &Mutex<StoreData>) -> CmdResult<Vec<Credential>> {
    let s = store.lock().map_err(poisoned)?;
    let mut creds = s.credentials.clone();
    drop(s);
    // 排序：收藏优先 → 登录次数降序 → 最后登录时间降序
    creds.sort_by(|a, b| {
        b.is_favorite
            .cmp(&a.is_favorite)
            .then_with(|| b.login_count.cmp(&a.login_count))
            .then_with(|| b.last_login_at.cmp(&a.last_login_at))
    });
    Ok(creds)
}

pub fn get_credential(store: &Mutex<StoreData>, id: String) -> CmdResult<Option<Credential>> {
    let s = store.lock().map_err(poisoned)?;
    Ok(s.credentials.iter().find(|c| c.id == id).cloned())
}

pub fn add_credential(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential: Credential,
) -> CmdResult<Credential> {
    add_credential_internal(store, master_password, credential, false)
}

pub fn add_landscape_credential(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential: Credential,
) -> CmdResult<Credential> {
    add_credential_internal(store, master_password, credential, true)
}

fn add_credential_internal(
    store: &Mutex<StoreData>,
    master_password: &str,
    mut credential: Credential,
    landscape: bool,
) -> CmdResult<Credential> {
    let mut guard = store.lock().map_err(poisoned)?;
    if landscape {
        super::sap::validate_landscape_draft(&credential, &guard.credentials)?;
    }
    reject_archived_group(&guard, credential.group_id.as_deref())?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交，避免内存/磁盘分叉

    // 写入前校验主密码：改密后会话仍持旧密码时，新凭据会用旧密钥加密，
    // 重启后 GCM 认证失败、密码永久丢失（v4 Must #3）
    ensure_master_password(&s, master_password)?;
    credential.id = Uuid::new_v4().to_string();
    if credential.config_id.is_some() {
        credential.config_id = Some(credential.id.clone());
    }
    credential.encrypted_password =
        storage::encrypt_credential_password(&s, master_password, &credential.password)?;
    credential.rotation = (!credential.password.is_empty()).then(|| PasswordRotation {
        saved_at: Utc::now(),
        history: Vec::new(),
    });
    credential.other_logins.clear();
    credential.password.zeroize();

    credential.login_count = 0;
    credential.last_login_at = None;
    credential.created_at = Utc::now();
    credential.updated_at = Utc::now();

    let group_id = storage::business_group(&s.groups, credential.group_id.as_deref())
        .map(|group| group.id.clone());
    credential.group_id = group_id.clone();

    if let Some(ref gid) = group_id {
        if !gid.is_empty() {
            // entries 仅为兼容冗余轨，失败不阻断（归属以 group_id 为事实源）
            let _ = storage::add_credential_to_group(&mut s, &credential.id, gid);
        }
    }

    s.credentials.push(credential.clone());
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存

    Ok(credential)
}

pub fn update_credential(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential: Credential,
) -> CmdResult<Credential> {
    update_credential_with_save(store, master_password, credential, storage::save_store)
}

fn update_credential_with_save(
    store: &Mutex<StoreData>,
    master_password: &str,
    mut credential: Credential,
    save: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<Credential> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交，避免内存/磁盘分叉

    let idx = s
        .credentials
        .iter()
        .position(|c| c.id == credential.id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "凭据",
            id: credential.id.clone(),
        })?;

    // 获取旧分组 ID
    let old_group_id = s.credentials[idx].group_id.clone();
    if old_group_id != credential.group_id {
        reject_archived_group(&s, credential.group_id.as_deref())?;
    }

    let existing = &mut s.credentials[idx];
    existing.use_login_account(
        &credential.system_id,
        &credential.client,
        &credential.username,
    );
    credential.encrypted_password = std::mem::take(&mut existing.encrypted_password);
    credential.rotation = existing.rotation.take();
    credential.other_logins = std::mem::take(&mut existing.other_logins);
    let new_secret = Zeroizing::new(std::mem::take(&mut credential.password));
    if !new_secret.is_empty() {
        ensure_master_password(&s, master_password)?;
        let key = Zeroizing::new(derive_key(
            master_password,
            &s.salt,
            s.key_derivation_version,
        )?);
        replace_login_secret(&mut credential, &new_secret, &key, s.encryption_version)?;
    }

    // 保留原有的 login_count 和 last_login_at
    credential.login_count = s.credentials[idx].login_count;
    credential.last_login_at = s.credentials[idx].last_login_at;
    credential.updated_at = Utc::now();

    let old_business_group = storage::business_group(&s.groups, old_group_id.as_deref());
    let new_business_group = storage::business_group(&s.groups, credential.group_id.as_deref());
    // 仅编辑环境时保留旧版未分组记录的存储归属，兼容已有脚本目录。
    let new_group_id = if old_business_group.map(|g| &g.id) == new_business_group.map(|g| &g.id) {
        old_group_id.clone()
    } else {
        new_business_group.map(|g| g.id.clone())
    };
    // 表单不管理这些字段，整体替换前必须从原凭据带回（v4 Must #1）
    preserve_unmanaged_fields(&mut credential, &s.credentials[idx]);
    credential.group_id = old_group_id.clone();
    credential.set_group_membership(new_group_id.clone());
    s.credentials[idx] = credential.clone();

    // 如果分组变更，同步更新分组的 entries 列表
    if old_group_id != new_group_id {
        let cred_id = credential.id.clone();

        // 从所有分组中移除该凭据
        for group in &mut s.groups {
            group.entries.retain(|eid| eid != &cred_id);
        }

        // 添加到新分组（entries 冗余轨失败不阻断）
        if let Some(ref gid) = new_group_id {
            if !gid.is_empty() {
                let _ = storage::add_credential_to_group(&mut s, &cred_id, gid);
            }
        }
    }

    save(&s)?;
    *guard = s; // 持久化成功，提交内存

    Ok(credential)
}

pub fn delete_credential(store: &Mutex<StoreData>, id: String) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    s.credentials.retain(|c| c.id != id);
    for group in &mut s.groups {
        group.entries.retain(|eid| eid != &id);
    }
    storage::save_store(&s).map_err(|e| {
        CommandError::Other(format!("保存失败: {e}（可能被杀毒软件占用，请稍后重试）"))
    })?;
    *guard = s; // 持久化成功，提交内存
    Ok(())
}

/// 撤销删除：原样恢复凭据（保留 id/加密密码/统计/收藏/分组归属）
pub fn restore_credentials(
    store: &Mutex<StoreData>,
    credentials: Vec<Credential>,
) -> CmdResult<usize> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    let mut restored = 0;
    for mut cred in credentials {
        // 已存在同 ID 则跳过，避免重复
        if s.credentials.iter().any(|c| c.id == cred.id) {
            continue;
        }
        cred.password = String::new();
        cred.updated_at = Utc::now();
        // 原分组已删除时恢复到未分组，脚本仍使用原目录。
        let target = match cred.group_id.clone() {
            Some(ref gid) if !gid.is_empty() && s.groups.iter().any(|g| &g.id == gid) => {
                Some(gid.clone())
            }
            _ => None,
        };
        cred.set_group_membership(target.clone());
        if let Some(ref gid) = target {
            // entries 冗余轨，失败不阻断
            let _ = storage::add_credential_to_group(&mut s, &cred.id, gid);
        }
        s.credentials.push(cred);
        restored += 1;
    }
    if restored > 0 {
        storage::save_store(&s)?;
        *guard = s; // 持久化成功，提交内存
    }
    Ok(restored)
}

/// 保存一个明确提交的新密码。当前密码与历史记录由调用方一起持久化。
pub(super) fn replace_login_secret(
    credential: &mut Credential,
    new_secret: &str,
    key: &[u8; 32],
    version: u32,
) -> CmdResult<()> {
    if new_secret.is_empty() {
        return Ok(());
    }
    let current = &credential.encrypted_password;
    let has_previous = if current.is_empty() {
        false
    } else {
        let previous = Zeroizing::new(storage::decrypt_login_secret(current, key, version)?);
        if previous.as_str() == new_secret {
            return Ok(());
        }
        !previous.is_empty()
    };
    let encrypted = storage::encrypt_login_secret(new_secret, key, version)?;
    let now = Utc::now();
    let previous = std::mem::replace(&mut credential.encrypted_password, encrypted);
    let rotation = credential.rotation.get_or_insert_with(|| PasswordRotation {
        saved_at: now,
        history: Vec::new(),
    });
    if has_previous {
        rotation.history.insert(
            0,
            PreviousPassword {
                encrypted: previous,
                replaced_at: now,
            },
        );
        rotation.history.truncate(HISTORY_LIMIT);
    }
    rotation.saved_at = now;
    Ok(())
}

fn login_secret_snapshot(
    store: &Mutex<StoreData>,
    account: &Credential,
) -> CmdResult<(Option<Credential>, String, u32, u32)> {
    let s = store.lock().map_err(poisoned)?;
    let saved = if account.id.is_empty() {
        None
    } else {
        Some(
            s.credentials
                .iter()
                .find(|c| c.id == account.id)
                .ok_or_else(|| CommandError::NotFound {
                    entity: "凭据",
                    id: account.id.clone(),
                })?,
        )
    };
    Ok((
        saved.cloned(),
        s.salt.clone(),
        s.key_derivation_version,
        s.encryption_version,
    ))
}

pub fn reveal_login_secret(
    store: &Mutex<StoreData>,
    master: &str,
    account: &Credential,
    history_index: Option<usize>,
) -> CmdResult<Zeroizing<String>> {
    let (saved, salt, kdf, version) = login_secret_snapshot(store, account)?;
    let encrypted = saved.as_ref().and_then(|saved| {
        let (current, rotation) =
            saved.login_secrets_for(&account.system_id, &account.client, &account.username);
        match history_index {
            None => Some(current),
            Some(index) => rotation?
                .history
                .get(index)
                .map(|entry| entry.encrypted.as_str()),
        }
    });
    let Some(encrypted) = encrypted.filter(|value| !value.is_empty()) else {
        return Ok(Zeroizing::new(String::new()));
    };
    let key = Zeroizing::new(derive_key(master, &salt, kdf)?);
    Ok(Zeroizing::new(storage::decrypt_login_secret(
        encrypted, &key, version,
    )?))
}

pub fn generate_login_secret(
    store: &Mutex<StoreData>,
    master: &str,
    account: &Credential,
    length: usize,
    symbols: bool,
) -> CmdResult<Zeroizing<String>> {
    if !(8..=40).contains(&length) {
        return Err(CommandError::InvalidInput(
            "密码长度必须介于 8 到 40 位。".into(),
        ));
    }
    let (saved, salt, kdf, version) = login_secret_snapshot(store, account)?;
    let mut used = Vec::new();
    if let Some(saved) = saved {
        let (current, rotation) =
            saved.login_secrets_for(&account.system_id, &account.client, &account.username);
        let ciphertexts = std::iter::once(current)
            .chain(
                rotation
                    .iter()
                    .flat_map(|rotation| &rotation.history)
                    .map(|entry| entry.encrypted.as_str()),
            )
            .filter(|encrypted| !encrypted.is_empty());
        let key = Zeroizing::new(derive_key(master, &salt, kdf)?);
        for encrypted in ciphertexts {
            used.push(Zeroizing::new(storage::decrypt_login_secret(
                encrypted, &key, version,
            )?));
        }
    }
    Ok(generate_distinct_secret(length, symbols, &used))
}

fn generate_distinct_secret(
    length: usize,
    symbols: bool,
    used: &[Zeroizing<String>],
) -> Zeroizing<String> {
    let mut groups: Vec<&[u8]> = vec![
        b"ABCDEFGHJKLMNPQRSTUVWXYZ",
        b"abcdefghijkmnopqrstuvwxyz",
        b"23456789",
    ];
    if symbols {
        groups.push(b"!@#_+-=");
    }
    let alphabet: Vec<u8> = groups
        .iter()
        .flat_map(|group| group.iter().copied())
        .collect();
    let mut rng = rand::rng();
    loop {
        let mut bytes = Zeroizing::new(Vec::with_capacity(length));
        for group in &groups {
            bytes.push(*group.choose(&mut rng).expect("nonempty character group"));
        }
        for _ in groups.len()..length {
            bytes.push(*alphabet.choose(&mut rng).expect("nonempty alphabet"));
        }
        bytes.shuffle(&mut rng);
        let candidate = std::str::from_utf8(&bytes).expect("ASCII alphabet");
        if used
            .iter()
            .all(|previous| !previous.eq_ignore_ascii_case(candidate))
        {
            return Zeroizing::new(candidate.to_owned());
        }
    }
}

/// 获取解密后的密码（用于复制到剪贴板，前端配合自动清空策略）
pub fn get_decrypted_password(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_id: String,
) -> CmdResult<String> {
    let (encrypted, salt, kdv, ev) = {
        let s = store.lock().map_err(poisoned)?;
        let cred = s
            .credentials
            .iter()
            .find(|c| c.id == credential_id)
            .ok_or_else(|| CommandError::NotFound {
                entity: "凭据",
                id: credential_id.clone(),
            })?;
        (
            cred.encrypted_password.clone(),
            s.salt.clone(),
            s.key_derivation_version,
            s.encryption_version,
        )
    };
    if encrypted.is_empty() {
        return Ok(String::new());
    }
    let key = derive_key(master_password, &salt, kdv)?;
    if ev >= 1 {
        decrypt_gcm(&encrypted, &key).map_err(CommandError::from)
    } else {
        decrypt(&encrypted, &key).map_err(CommandError::from)
    }
}

// === Groups ===

fn is_archived_group(store: &StoreData, group_id: Option<&str>) -> bool {
    group_id.is_some_and(|id| store.groups.iter().any(|g| g.id == id && g.is_archived()))
}

pub(super) fn reject_archived_group(store: &StoreData, group_id: Option<&str>) -> CmdResult<()> {
    if is_archived_group(store, group_id) {
        return Err(CommandError::InvalidInput(
            "目标分组已归档，请先恢复分组或选择其他分组。".into(),
        ));
    }
    Ok(())
}

pub(super) fn login_credential<'a>(store: &'a StoreData, id: &str) -> CmdResult<&'a Credential> {
    let credential = store
        .credentials
        .iter()
        .find(|c| c.id == id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "凭据",
            id: id.to_string(),
        })?;
    if is_archived_group(store, credential.group_id.as_deref()) {
        return Err(CommandError::InvalidInput(
            "该连接所在分组已归档。请在「分组管理」恢复分组后再登录。".into(),
        ));
    }
    Ok(credential)
}

pub(super) fn check_login_credential(store: &Mutex<StoreData>, id: &str) -> CmdResult<()> {
    let s = store.lock().map_err(poisoned)?;
    login_credential(&s, id).map(|_| ())
}

pub fn get_groups(store: &Mutex<StoreData>) -> CmdResult<Vec<Group>> {
    let s = store.lock().map_err(poisoned)?;
    Ok(s.groups.clone())
}

#[derive(Clone)]
pub struct GroupOrderChange {
    previous: Vec<String>,
    current: Vec<String>,
}

/// 将业务分组插到目标分组之前或之后。
pub fn move_business_group(
    store: &Mutex<StoreData>, source: &str, target: &str, after: bool,
) -> CmdResult<Option<GroupOrderChange>> {
    let mut guard = store.lock().map_err(poisoned)?;
    move_business_group_with(&mut guard, source, target, after, storage::save_store)
}

fn move_business_group_with(
    current: &mut StoreData,
    source: &str,
    target: &str,
    after: bool,
    save: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<Option<GroupOrderChange>> {
    let slots = business_group_slots(current);
    let order: Vec<_> = slots.iter().map(|&slot| current.groups[slot].id.clone()).collect();
    let position = |id: &str| order.iter().position(|group_id| group_id == id)
        .ok_or_else(|| CommandError::NotFound { entity: "可排序分组", id: id.to_owned() });
    let source = position(source)?;
    let target = position(target)?;
    if source == target { return Ok(None); }
    let destination = target - usize::from(source < target) + usize::from(after);
    if source == destination { return Ok(None); }

    let mut positions = slots.clone();
    let moved = positions.remove(source);
    positions.insert(destination, moved);
    let reordered = positions.iter().map(|&slot| current.groups[slot].id.clone()).collect();
    save_group_order(current, &slots, &positions, save)?;
    Ok(Some(GroupOrderChange { previous: order, current: reordered }))
}

pub fn undo_group_order(store: &Mutex<StoreData>, change: GroupOrderChange) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    undo_group_order_with(&mut guard, change, storage::save_store)
}

fn undo_group_order_with(
    current: &mut StoreData,
    change: GroupOrderChange,
    save: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<()> {
    let slots = business_group_slots(current);
    if !slots.iter().map(|&slot| &current.groups[slot].id).eq(&change.current) {
        return Err(CommandError::Other("分组顺序已变化，请重新调整分组。".into()));
    }
    let positions_by_id: HashMap<_, _> = slots.iter().map(|&slot| (current.groups[slot].id.as_str(), slot)).collect();
    let previous: Vec<_> = change.previous.iter().map(|id| positions_by_id[id.as_str()]).collect();
    save_group_order(current, &slots, &previous, save)
}

fn business_group_slots(current: &StoreData) -> Vec<usize> {
    current.groups.iter().enumerate()
        .filter(|(_, group)| group.is_business_group() && !group.is_archived())
        .map(|(index, _)| index).collect()
}

fn save_group_order(
    current: &mut StoreData,
    slots: &[usize],
    positions: &[usize],
    save: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<()> {
    let mut working = current.clone();
    for (&slot, &position) in slots.iter().zip(positions) {
        working.groups[slot] = current.groups[position].clone();
    }
    save(&working)?;
    *current = working;
    Ok(())
}

pub fn add_group(store: &Mutex<StoreData>, mut group: Group) -> CmdResult<Group> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    // 用户创建的分组永远不是系统分组或默认分组
    group.id = Uuid::new_v4().to_string();
    group.is_system = false;
    group.is_default = false;
    group.archived = false;
    group.created_at = Utc::now();
    group.updated_at = Utc::now();
    s.groups.push(group.clone());
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(group)
}

pub fn update_group(store: &Mutex<StoreData>, mut group: Group) -> CmdResult<Group> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    let idx = s
        .groups
        .iter()
        .position(|g| g.id == group.id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "分组",
            id: group.id.clone(),
        })?;

    // 系统分组和默认分组不可修改名称
    if storage::is_group_protected(&s, &group.id) {
        return Err(CommandError::Other("系统分组不可修改".to_string()));
    }

    group.archived = s.groups[idx].archived;
    group.is_system = s.groups[idx].is_system;
    group.is_default = s.groups[idx].is_default;
    group.updated_at = Utc::now();
    s.groups[idx] = group.clone();
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(group)
}

/// 重命名分组
pub fn rename_group(store: &Mutex<StoreData>, group_id: String, new_name: String) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    let idx = s
        .groups
        .iter()
        .position(|g| g.id == group_id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "分组",
            id: group_id.clone(),
        })?;

    // 系统分组和默认分组不可修改名称
    if storage::is_group_protected(&s, &group_id) {
        return Err(CommandError::Other("系统分组不可修改".to_string()));
    }

    s.groups[idx].group_name = new_name;
    s.groups[idx].updated_at = Utc::now();
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(())
}

/// 仅更改本机分组状态，凭据及分组成员随原库保留。
pub fn set_group_archived(store: &Mutex<StoreData>, group_id: &str, archived: bool) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    set_group_archived_with(&mut guard, group_id, archived, storage::save_store)
}

fn set_group_archived_with(
    store: &mut StoreData,
    group_id: &str,
    archived: bool,
    persist: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<()> {
    let index = store
        .groups
        .iter()
        .position(|g| g.id == group_id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "分组",
            id: group_id.to_string(),
        })?;
    let group = &store.groups[index];
    if group.is_system || group.is_default {
        return Err(CommandError::InvalidInput("系统分组和内置默认分组无法归档。".into()));
    }
    if archived && store.settings.default_group == group_id {
        return Err(CommandError::InvalidInput("请先取消该分组的启动默认设置。".into()));
    }
    if group.archived == archived {
        return Ok(());
    }

    let mut working = store.clone();
    working.groups[index].archived = archived;
    working.groups[index].updated_at = Utc::now();
    persist(&working)?;
    *store = working;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct GroupMove {
    credential_id: String,
    from: Option<String>,
    to: Option<String>,
    moved_at: chrono::DateTime<Utc>,
}

/// 拖放、单条和批量移动共用同一个保存入口。空目标代表未分组。
pub fn batch_move_to_group(
    store: &Mutex<StoreData>,
    ids: Vec<String>,
    target: Option<String>,
) -> CmdResult<Vec<GroupMove>> {
    let mut guard = store.lock().map_err(poisoned)?;
    apply_group_moves(&mut guard, ids.into_iter().map(|id| (id, target.clone(), None)), storage::save_store)
}

pub fn undo_group_moves(store: &Mutex<StoreData>, moves: Vec<GroupMove>) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let undo = moves.into_iter().map(|m| (m.credential_id, m.from, Some((m.to, m.moved_at))));
    apply_group_moves(&mut guard, undo, storage::save_store).map(|_| ())
}

type GroupMoveRequest = (String, Option<String>, Option<(Option<String>, chrono::DateTime<Utc>)>);

fn apply_group_moves(
    current: &mut StoreData,
    requests: impl IntoIterator<Item = GroupMoveRequest>,
    save: impl FnOnce(&StoreData) -> Result<(), storage::StorageError>,
) -> CmdResult<Vec<GroupMove>> {
    let mut working = current.clone();
    let mut moves = Vec::new();
    for (id, target, expected) in requests {
        if let Some(target) = target.as_deref() {
            storage::business_group(&working.groups, Some(target)).ok_or_else(|| CommandError::NotFound {
                entity: "目标分组", id: target.to_owned(),
            })?;
            reject_archived_group(&working, Some(target))?;
        }
        let cred = working.credentials.iter_mut().find(|cred| cred.id == id)
            .ok_or_else(|| CommandError::NotFound { entity: "连接", id: id.clone() })?;
        let source = storage::business_group(&working.groups, cred.group_id.as_deref());
        if source.is_some_and(Group::is_archived) {
            return Err(CommandError::InvalidInput("连接所在分组已归档，请先恢复分组。".into()));
        }
        let from = source.map(|group| group.id.clone());
        if expected.is_some_and(|(group, at)| group != from || at != cred.updated_at) {
            return Err(CommandError::InvalidInput("连接已发生变化，请重新选择目标分组。".into()));
        }
        if from == target {
            continue;
        }
        let moved_at = Utc::now();
        cred.set_group_membership(target.clone());
        cred.updated_at = moved_at;
        for group in &mut working.groups {
            group.entries.retain(|entry| entry != &id);
        }
        if let Some(target) = &target {
            storage::add_credential_to_group(&mut working, &id, target)?;
        }
        moves.push(GroupMove { credential_id: id, from, to: target, moved_at });
    }
    if !moves.is_empty() {
        save(&working)?;
        *current = working;
    }
    Ok(moves)
}

/// 批量设置收藏（true=收藏，false=取消收藏）
pub fn batch_favorite(
    store: &Mutex<StoreData>,
    credential_ids: Vec<String>,
    favorite: bool,
) -> CmdResult<usize> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    let mut affected = 0;

    // 收藏排序序号：新增收藏时取当前最大值
    let max_order = s
        .credentials
        .iter()
        .filter_map(|c| c.favorite_order)
        .max()
        .unwrap_or(0);
    let mut next_order = max_order + 1;

    for id in &credential_ids {
        if let Some(cred) = s.credentials.iter_mut().find(|c| &c.id == id) {
            if favorite && !cred.is_favorite {
                cred.is_favorite = true;
                cred.favorite_order = Some(next_order);
                next_order += 1;
            } else if !favorite && cred.is_favorite {
                cred.is_favorite = false;
                cred.favorite_order = None;
            } else {
                continue;
            }
            cred.updated_at = Utc::now();
            affected += 1;
        }
    }

    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(affected)
}

/// 批量设置登录语言（ZH / EN / JA）
pub fn batch_set_language(
    store: &Mutex<StoreData>,
    credential_ids: Vec<String>,
    language: String,
) -> CmdResult<usize> {
    if !matches!(language.as_str(), "ZH" | "EN" | "JA") {
        return Err(CommandError::InvalidInput(format!(
            "无效的语言代码: {language}"
        )));
    }
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    let mut affected = 0;

    for id in &credential_ids {
        if let Some(cred) = s.credentials.iter_mut().find(|c| &c.id == id) {
            if cred.language == language {
                continue; // 幂等：无变化项不计入 affected
            }
            cred.language = language.clone();
            cred.updated_at = Utc::now();
            affected += 1;
        }
    }

    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(affected)
}

/// 批量设置环境分类（production / test / development / configuration / ""=未分类）
pub fn batch_set_environment(
    store: &Mutex<StoreData>,
    credential_ids: Vec<String>,
    environment: String,
) -> CmdResult<usize> {
    if !matches!(
        environment.as_str(),
        "production" | "test" | "development" | "configuration" | ""
    ) {
        return Err(CommandError::InvalidInput(format!(
            "无效的环境分类: {environment}"
        )));
    }
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交
    let mut affected = 0;

    for id in &credential_ids {
        if let Some(cred) = s.credentials.iter_mut().find(|c| &c.id == id) {
            if cred.environment == environment {
                continue; // 幂等：无变化项不计入 affected
            }
            cred.environment = environment.clone();
            cred.updated_at = Utc::now();
            affected += 1;
        }
    }

    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(affected)
}

pub fn delete_group(store: &Mutex<StoreData>, id: String) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    // 系统分组和默认分组不可删除
    if storage::is_group_protected(&s, &id) {
        return Err(CommandError::Other("系统分组不可删除".to_string()));
    }

    // 删除业务分组后保留连接和挂载脚本。
    for cred in &mut s.credentials {
        if cred.group_id.as_deref() == Some(&id) {
            cred.set_group_membership(None);
        }
    }
    s.groups.retain(|g| g.id != id);
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(())
}

/// 删除分组（带选项）
/// mode: "move" = 解除凭据归属后删除分组
///       "delete" = 删除分组内所有凭据后删除分组
pub fn delete_group_with_options(
    store: &Mutex<StoreData>,
    id: String,
    mode: String,
) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    // 系统分组和默认分组不可删除
    if storage::is_group_protected(&s, &id) {
        return Err(CommandError::Other("系统分组不可删除".to_string()));
    }

    // 获取分组内的凭据 ID 列表（以 cred.group_id 为事实源；
    // group.entries 是兼容冗余轨可能滞后：旧数据会漏删凭据、
    // 甚至误删已移到其他分组的凭据）
    let entry_ids: Vec<String> = s
        .credentials
        .iter()
        .filter(|c| c.group_id.as_deref() == Some(&id))
        .map(|c| c.id.clone())
        .collect();

    match mode.as_str() {
        "move" => {
            for cred in &mut s.credentials {
                if cred.group_id.as_deref() == Some(&id) {
                    cred.set_group_membership(None);
                    cred.updated_at = Utc::now();
                }
            }
        }
        "delete" => {
            // 删除分组内所有凭据
            s.credentials.retain(|c| !entry_ids.contains(&c.id));
        }
        other => {
            return Err(CommandError::InvalidInput(format!(
                "无效的删除模式: {other}"
            )));
        }
    }

    // 删除分组本身
    s.groups.retain(|g| g.id != id);
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(())
}

/// 将凭据移动到指定分组
pub fn move_credential_to_group(
    store: &Mutex<StoreData>,
    credential_id: String,
    group_id: String,
) -> CmdResult<()> {
    batch_move_to_group(store, vec![credential_id], Some(group_id)).map(|_| ())
}

// === 收藏 ===

/// 切换凭据收藏状态
pub fn toggle_favorite(store: &Mutex<StoreData>, credential_id: String) -> CmdResult<bool> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    let max_order = s
        .credentials
        .iter()
        .filter_map(|c| c.favorite_order)
        .max()
        .unwrap_or(0);

    let cred = s
        .credentials
        .iter_mut()
        .find(|c| c.id == credential_id)
        .ok_or_else(|| CommandError::NotFound {
            entity: "凭据",
            id: credential_id.clone(),
        })?;

    cred.is_favorite = !cred.is_favorite;
    if cred.is_favorite {
        // 设置排序序号为当前最大+1
        cred.favorite_order = Some(max_order + 1);
    } else {
        cred.favorite_order = None;
    }
    cred.updated_at = Utc::now();

    let is_fav = cred.is_favorite;
    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(is_fav)
}

/// 重排序收藏列表
pub fn reorder_favorites(store: &Mutex<StoreData>, ordered_ids: Vec<String>) -> CmdResult<()> {
    let mut guard = store.lock().map_err(poisoned)?;
    let mut s = guard.clone(); // 工作副本：持久化成功后才提交

    for (idx, id) in ordered_ids.iter().enumerate() {
        if let Some(cred) = s.credentials.iter_mut().find(|c| &c.id == id) {
            cred.favorite_order = Some(idx as u32);
            cred.updated_at = Utc::now();
        }
    }

    storage::save_store(&s)?;
    *guard = s; // 持久化成功，提交内存
    Ok(())
}

// === 连接分享 ===

/// 生成与 SAP Logon 字段一致的分享文本（不含密码）
fn format_share_text(cred: &Credential) -> String {
    // 系统标识 = SID（3 位，如 PRD）；老数据 system_id 为空时回退 connection_id
    let sid = if cred.system_id.is_empty() {
        &cred.connection_id
    } else {
        &cred.system_id
    };
    let mut lines = Vec::new();
    lines.push(format!("系统标识: {}", sid));
    if let Some(ref dn) = cred.display_name {
        if !dn.is_empty() {
            lines.push(format!("显示名称: {}", dn));
        }
    }
    lines.push(format!("客户端: {}", cred.client));
    lines.push(format!("用户名: {}", cred.username));
    lines.push(format!("语言: {}", cred.language));
    // 服务器信息（按连接类型输出，与 SAP Logon 字段对应）
    if cred.connection_type == "load_balancing" {
        lines.push(format!("消息服务器: {}", cred.message_server));
        if !cred.message_server_port.is_empty() {
            lines.push(format!("消息服务器端口: {}", cred.message_server_port));
        }
        if !cred.logon_group.is_empty() {
            lines.push(format!("登录组: {}", cred.logon_group));
        }
    } else {
        lines.push(format!("应用服务器: {}", cred.app_server));
        if !cred.system_number.is_empty() {
            lines.push(format!("实例编号: {}", cred.system_number));
        }
    }
    if !cred.environment.is_empty() {
        let env_name = match cred.environment.as_str() {
            "production" => "生产环境",
            "test" => "测试环境",
            "development" => "开发环境",
            "configuration" => "配置环境",
            _ => "未分类",
        };
        lines.push(format!("环境: {}", env_name));
    }
    lines.join("\n")
}

/// 剪贴板写入（可能被其他进程阻塞，必须在释放 store 锁之后调用）
fn write_clipboard(text: &str) -> CmdResult<()> {
    let mut cb = arboard::Clipboard::new().map_err(|e| CommandError::External(e.to_string()))?;
    cb.set_text(text.to_string())
        .map_err(|e| CommandError::External(e.to_string()))?;
    Ok(())
}

/// 分享单条连接信息（不含凭据）到剪贴板。
/// 构造文本时持锁，剪贴板操作在释放锁之后执行。
pub fn share_credential(store: &Mutex<StoreData>, credential_id: String) -> CmdResult<String> {
    let text = {
        let s = store.lock().map_err(poisoned)?;
        let cred = s
            .credentials
            .iter()
            .find(|c| c.id == credential_id)
            .ok_or_else(|| CommandError::NotFound {
                entity: "凭据",
                id: credential_id.clone(),
            })?;
        format_share_text(cred)
    };
    write_clipboard(&text)?;
    Ok(text)
}

/// v5 Should #11：批量分享把全部文本拼成一段后**一次**写入剪贴板。
/// 逐条调 `share_credential` 时每条都覆盖剪贴板，最终只剩最后一条却报
/// 「已分享 N 个」，属假成功。返回 `(成功条数, 失败条数)`。
pub fn share_credentials_batch(
    store: &Mutex<StoreData>,
    credential_ids: Vec<String>,
) -> CmdResult<(usize, usize)> {
    let mut texts = Vec::new();
    let mut failed = 0usize;
    {
        let s = store.lock().map_err(poisoned)?;
        for id in &credential_ids {
            match s.credentials.iter().find(|c| c.id == *id) {
                Some(cred) => texts.push(format_share_text(cred)),
                None => {
                    log::warn!("批量分享跳过不存在的凭据: {id}");
                    failed += 1;
                }
            }
        }
    }
    if !texts.is_empty() {
        write_clipboard(&texts.join("\n\n"))?;
    }
    Ok((texts.len(), failed))
}

// === 批量登录 ===

/// 批量登录多个凭据
/// 不在 sleep 期间持有锁，避免阻塞其他操作
pub fn batch_login(
    store: &Mutex<StoreData>,
    master_password: &str,
    credential_ids: Vec<String>,
    interval_secs: u64,
) -> CmdResult<usize> {
    // 阶段1：加锁，克隆所需数据，派生密钥（仅一次），释放锁。
    // 密钥用 Zeroizing 包装：整个批量登录期间驻留，函数结束自动清零
    let (creds_to_login, key, enc_version, custom_sap_path) = {
        let s = store.lock().map_err(poisoned)?;
        let key = zeroize::Zeroizing::new(derive_key(
            master_password,
            &s.salt,
            s.key_derivation_version,
        )?);
        let enc_version = s.encryption_version;
        let custom_sap_path = s.settings.sap_logon_path.clone();
        let mut by_id = HashMap::with_capacity(s.credentials.len());
        for credential in &s.credentials {
            by_id.entry(credential.id.as_str()).or_insert(credential);
        }
        let creds: Vec<Credential> = credential_ids
            .iter()
            .filter_map(|id| by_id.get(id.as_str()).map(|&credential| credential.clone()))
            .filter(|c| !c.username.is_empty())
            .collect();
        (creds, key, enc_version, custom_sap_path)
    };

    let now = Utc::now();
    let mut launched_ids: Vec<String> = Vec::new();

    /// 记录已发起的登录，用于常用和最近使用排序。
    /// 记账属尽力而为：锁毒化/保存失败仅记日志，不覆盖真正的业务错误。
    fn record_launches(
        store: &Mutex<StoreData>,
        launched_ids: &[String],
        now: chrono::DateTime<Utc>,
    ) {
        if launched_ids.is_empty() {
            return;
        }
        let mut s = match store.lock() {
            Ok(s) => s,
            Err(e) => {
                log::warn!("登录记账：存储锁不可用: {e}");
                return;
            }
        };
        let mut counts = HashMap::with_capacity(launched_ids.len());
        for id in launched_ids {
            *counts.entry(id.as_str()).or_insert(0) += 1;
        }
        for c in &mut s.credentials {
            if let Some(count) = counts.remove(c.id.as_str()) {
                c.login_count += count;
                c.last_login_at = Some(now);
            }
        }
        if let Err(e) = storage::save_store(&s) {
            log::warn!("登录记账落盘失败（内存已更新）: {e}");
        }
    }

    // 阶段2：不加锁，执行 SAP 登录 + sleep
    for (idx, cred) in creds_to_login.iter().enumerate() {
        if idx > 0 && interval_secs > 0 {
            std::thread::sleep(std::time::Duration::from_secs(interval_secs));
        }

        // 解密失败时仍保留此前发起的登录记录。
        let password = if enc_version >= 1 {
            match decrypt_gcm(&cred.encrypted_password, &key) {
                Ok(p) => p,
                Err(e) => {
                    record_launches(store, &launched_ids, now);
                    return Err(CommandError::External(format!(
                        "解密 {} 失败: {}（已发起 {} 条登录，请先检查 SAP 窗口）",
                        cred.connection_id, e, launched_ids.len()
                    )));
                }
            }
        } else {
            match decrypt(&cred.encrypted_password, &key) {
                Ok(p) => p,
                Err(e) => {
                    record_launches(store, &launched_ids, now);
                    return Err(CommandError::External(format!(
                        "解密 {} 失败: {}（已发起 {} 条登录，请先检查 SAP 窗口）",
                        cred.connection_id, e, launched_ids.len()
                    )));
                }
            }
        };

        let params = crate::sap_automation::SapLoginParams {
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
            custom_sap_path: custom_sap_path.clone(),
            bound_sap_gui_path: cred.sap_gui_path.clone(),
        };

        // 每条启动前重新核对归属，覆盖等待间隔中已经归档或移动的连接。
        let attempt = check_login_credential(store, &cred.id).and_then(|()| {
            crate::sap_automation::login_to_sap(&params)
                .map_err(|e| CommandError::External(e.to_string()))
        });
        match attempt {
            Ok(()) => {
                launched_ids.push(cred.id.clone());
            }
            Err(e) => {
                // 保留此前发起的登录记录再返回启动错误。
                record_launches(store, &launched_ids, now);
                return Err(CommandError::External(format!(
                    "无法发起 {} 的登录: {}（已发起 {} 条登录，请先检查 SAP 窗口）",
                    cred.connection_id, e, launched_ids.len()
                )));
            }
        }
    }

    // 启动进程只确认请求已发起，SAP 的认证结果在 GUI 中查看。
    record_launches(store, &launched_ids, now);
    Ok(launched_ids.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dragging_business_groups_persists_order_without_changing_membership() {
        let mut store = storage::create_empty_store();
        for (id, archived) in [("a", false), ("archived", true), ("b", false), ("c", false)] {
            store.groups.push(serde_json::from_value(serde_json::json!({
                "id": id, "archived": archived, "entries": [id],
            })).unwrap());
        }
        store.credentials.push(Credential { id: "a".into(), group_id: Some("a".into()), ..Default::default() });
        let built_in_count = store.groups.len() - 4;
        let order = |s: &StoreData| s.groups[built_in_count..].iter().map(|g| g.id.clone()).collect::<Vec<_>>();
        let failed = move_business_group_with(&mut store, "a", "c", true, |_| {
            Err(storage::StorageError::Io(std::io::Error::other("simulated write failure")))
        });
        assert!(failed.is_err());
        assert_eq!(order(&store), ["a", "archived", "b", "c"]);
        let change = move_business_group_with(&mut store, "a", "c", true, |saved| {
            assert_eq!(order(saved), ["b", "archived", "c", "a"]);
            assert_eq!(saved.credentials[0].group_id.as_deref(), Some("a"));
            assert_eq!(saved.groups.last().unwrap().entries, ["a"]);
            Ok(())
        }).unwrap().unwrap();
        undo_group_order_with(&mut store, change.clone(), |_| Ok(())).unwrap();
        assert_eq!(order(&store), ["a", "archived", "b", "c"]);
        assert!(undo_group_order_with(&mut store, change, |_| panic!("stale order")).is_err());
        assert!(move_business_group_with(&mut store, "a", "b", false, |_| panic!("unchanged order")).unwrap().is_none());
        move_business_group_with(&mut store, "c", "b", false, |_| Ok(())).unwrap();
        assert_eq!(order(&store), ["a", "archived", "c", "b"]);
        assert!(move_business_group_with(&mut store, "a", "archived", true, |_| panic!("invalid target")).is_err());
    }

    #[test]
    fn group_move_persists_membership_and_preserves_environment_and_script() {
        let mut store = storage::create_empty_store();
        for (id, archived) in [("a", false), ("b", false), ("archived", true)] {
            store.groups.push(serde_json::from_value(serde_json::json!({
                "id": id, "group_name": id, "archived": archived,
            })).unwrap());
        }
        store.credentials.push(Credential {
            id: "entry".into(), group_id: Some("a".into()), environment: "test".into(),
            script_path: Some("scripts/a/entry/check.json".into()), ..Default::default()
        });
        storage::add_credential_to_group(&mut store, "entry", "a").unwrap();
        let request = || ("entry".into(), Some("b".into()), None);
        let failed = apply_group_moves(&mut store, [request()], |_| {
            Err(storage::StorageError::Io(std::io::Error::other("simulated write failure")))
        });
        assert!(failed.is_err());
        assert_eq!(store.credentials[0].group_id.as_deref(), Some("a"));
        let moves = apply_group_moves(&mut store, [request(), request()], |_| Ok(())).unwrap();
        let [moved] = moves.as_slice() else { panic!("expected one moved connection") };
        let serialized = serde_json::to_vec(&store).unwrap();
        let mut reloaded: StoreData = serde_json::from_slice(&serialized).unwrap();
        let connection = &reloaded.credentials[0];
        assert_eq!(connection.environment, "test");
        assert_eq!(connection.group_id.as_deref(), Some("b"));
        assert_eq!(connection.script_group_id(), Some("a"));
        assert_eq!(connection.script_path.as_deref(), Some("scripts/a/entry/check.json"));
        assert!(storage::business_group(&reloaded.groups, Some("a")).unwrap().entries.is_empty());
        assert_eq!(storage::business_group(&reloaded.groups, Some("b")).unwrap().entries, ["entry"]);
        for (id, target) in [("missing", "b"), ("entry", "archived"), ("entry", "group-test")] {
            assert!(apply_group_moves(&mut reloaded, [(id.into(), Some(target.into()), None)], |_| {
                panic!("invalid move must not persist");
            }).is_err());
        }
        apply_group_moves(&mut reloaded, [(moved.credential_id.clone(), moved.from.clone(),
            Some((moved.to.clone(), moved.moved_at)))], |_| Ok(())).unwrap();
        assert_eq!(reloaded.credentials[0].group_id.as_deref(), Some("a"));
        apply_group_moves(&mut reloaded, [("entry".into(), None, None)], |_| Ok(())).unwrap();
        assert!(reloaded.credentials[0].group_id.is_none());
        assert_eq!(reloaded.credentials[0].script_group_id(), Some("a"));
    }

    #[test]
    fn rotation_persists_only_real_changes_and_keeps_five_previous_values_per_account() {
        let master = "rotation-test-fixture";
        let store = store_with_master(master);
        let account = Credential {
            id: "entry".into(),
            system_id: "QAS".into(),
            client: "030".into(),
            username: "USER".into(),
            ..Default::default()
        };
        let mut initial = account.clone();
        {
            let mut data = store.lock().unwrap();
            initial.encrypted_password =
                storage::encrypt_credential_password(&data, master, "fixture-0").unwrap();
            data.credentials.push(initial.clone());
        }
        let submit = |account: &Credential, secret: &str| {
            let mut form = account.clone();
            form.password = secret.into();
            update_credential_with_save(&store, master, form, |_| Ok(())).unwrap()
        };
        for number in 1..=6 {
            let new_value = format!("fixture-{number}");
            let saved = submit(&account, &new_value);
            let rotation = saved.rotation.unwrap();
            assert_eq!(rotation.history.len(), number.min(HISTORY_LIMIT));
            assert_eq!(rotation.history[0].replaced_at, rotation.saved_at);
        }
        let mut renamed = account.clone();
        renamed.display_name = Some("Renamed".into());
        let unchanged =
            serde_json::to_value(&store.lock().unwrap().credentials[0].rotation).unwrap();
        for secret in ["", "fixture-6"] {
            let saved = submit(&renamed, secret);
            assert_eq!(serde_json::to_value(saved.rotation).unwrap(), unchanged);
        }
        let mut rejected = account.clone();
        rejected.password = "fixture-unsaved".into();
        assert!(update_credential_with_save(&store, master, rejected, |_| {
            Err(storage::StorageError::WritesBlockedAfterInitFailure)
        })
        .is_err());
        assert!(
            reveal_login_secret(&store, master, &account, None)
                .unwrap()
                .as_str()
                == "fixture-6"
        );
        assert!(
            reveal_login_secret(&store, master, &account, Some(4))
                .unwrap()
                .as_str()
                == "fixture-1"
        );

        let mut other = account.clone();
        other.client = "100".into();
        assert!(reveal_login_secret(&store, master, &other, None)
            .unwrap()
            .is_empty());
        assert!(submit(&other, "other-account-fixture")
            .rotation
            .unwrap()
            .history
            .is_empty());
        let saved = submit(&account, "");
        assert_eq!(serde_json::to_value(saved.rotation).unwrap(), unchanged);
        assert!(
            reveal_login_secret(&store, master, &other, None)
                .unwrap()
                .as_str()
                == "other-account-fixture"
        );

        let serialized = serde_json::to_string(&*store.lock().unwrap()).unwrap();
        assert!(!serialized.contains("fixture-"));
        let restored = Mutex::new(serde_json::from_str(&serialized).unwrap());
        assert!(
            reveal_login_secret(&restored, master, &account, Some(0))
                .unwrap()
                .as_str()
                == "fixture-5"
        );
    }

    #[test]
    fn generated_secrets_satisfy_character_options_and_exclude_known_values() {
        for (length, symbols) in [(8, false), (16, true), (40, true)] {
            let used = vec![
                Zeroizing::new("AbC1234x".to_owned()),
                Zeroizing::new("Dd56Ef78".to_owned()),
            ];
            let result = generate_distinct_secret(length, symbols, &used);
            assert_eq!(result.len(), length);
            assert!(result.bytes().any(|value| value.is_ascii_uppercase()));
            assert!(result.bytes().any(|value| value.is_ascii_lowercase()));
            assert!(result.bytes().any(|value| value.is_ascii_digit()));
            assert_eq!(
                result.bytes().any(|value| value.is_ascii_punctuation()),
                symbols
            );
            assert!(used
                .iter()
                .all(|value| !value.eq_ignore_ascii_case(&result)));
        }
    }

    #[test]
    fn archive_updates_only_group_status_after_persisting() {
        let mut store = storage::create_empty_store();
        store.groups.push(
            serde_json::from_value(serde_json::json!({
                "id": "custom",
                "group_name": "Custom",
                "entries": ["entry"]
            }))
            .unwrap(),
        );
        store.credentials.push(Credential {
            id: "entry".into(),
            group_id: Some("custom".into()),
            is_favorite: true,
            ..Default::default()
        });
        let original = serde_json::to_value(&store).unwrap();
        assert!(set_group_archived_with(&mut store, "custom", true, |_| {
            Err(storage::StorageError::WritesBlockedAfterInitFailure)
        })
        .is_err());
        assert_eq!(serde_json::to_value(&store).unwrap(), original);

        set_group_archived_with(&mut store, "custom", true, |working| {
            assert!(storage::archived_group_ids(&working.groups).contains("custom"));
            Ok(())
        })
        .unwrap();
        assert!(login_credential(&store, "entry").is_err());
        assert_eq!(serde_json::to_value(&store).unwrap()["credentials"], original["credentials"]);
        assert_eq!(store.groups.last().unwrap().entries, ["entry"]);
        set_group_archived_with(&mut store, "custom", false, |_| Ok(())).unwrap();
        assert!(login_credential(&store, "entry").unwrap().is_favorite);
    }

    #[test]
    fn archive_rejects_protected_and_startup_default_groups_before_persisting() {
        let mut store = storage::create_empty_store();
        store.groups.push(
            serde_json::from_value(serde_json::json!({"id": "custom"})).unwrap(),
        );
        store.settings.default_group = "custom".into();
        for id in ["group-default", "group-test", "custom"] {
            assert!(set_group_archived_with(&mut store, id, true, |_| {
                panic!("protected group must not be persisted");
            })
            .is_err());
        }
        assert!(storage::archived_group_ids(&store.groups).is_empty());
    }

    /// 回归 v4 Must #1：编辑保存不得丢失表单不管理的字段
    #[test]
    fn update_preserves_fields_not_owned_by_form() {
        let existing = Credential {
            script_path: Some("C:\\scripts\\auto.vbs".to_string()),
            uuid: "service-uuid".to_string(),
            favorite_order: Some(3),
            message_server_port: "3600".to_string(),
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            ..Default::default()
        };
        let mut form = Credential::default();
        preserve_unmanaged_fields(&mut form, &existing);
        assert_eq!(form.script_path, existing.script_path);
        assert_eq!(form.uuid, existing.uuid);
        assert_eq!(form.favorite_order, existing.favorite_order);
        assert_eq!(form.message_server_port, existing.message_server_port);
        assert_eq!(form.created_at, existing.created_at);
    }

    /// 回归 v4 Must #3：写凭据前必须验主密码，错误密码不得静默加密落盘
    #[test]
    fn credential_writes_reject_wrong_master_password() {
        let mut s = storage::create_empty_store();
        s.master_password_hash =
            crate::crypto::hash_password("correct", &s.salt, s.key_derivation_version).unwrap();
        assert!(ensure_master_password(&s, "correct").is_ok());
        assert!(matches!(
            ensure_master_password(&s, "wrong"),
            Err(CommandError::BadMasterPassword)
        ));
    }

    fn store_with_master(password: &str) -> Mutex<StoreData> {
        let mut s = storage::create_empty_store();
        s.master_password_hash =
            crate::crypto::hash_password(password, &s.salt, s.key_derivation_version).unwrap();
        Mutex::new(s)
    }

    /// v5 Should #12：测**调用点**而不是镜像辅助函数本身。
    /// 若把 add_credential 里的 `ensure_master_password(&s, ...)?` 删掉，
    /// 本用例会走到加密 + 落盘并返回 Ok，测试立刻失败。
    #[test]
    fn add_credential_call_site_rejects_wrong_master_password() {
        let store = store_with_master("correct");
        let cred = Credential {
            connection_id: "PRD".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            add_credential(&store, "wrong", cred),
            Err(CommandError::BadMasterPassword)
        ));
    }

    /// v5 Should #12：update_credential 的验密调用点也必须被钉住。
    #[test]
    fn update_credential_call_site_rejects_wrong_master_password() {
        let store = store_with_master("correct");
        {
            let mut s = store.lock().unwrap();
            s.credentials.push(Credential {
                id: "cred-1".to_string(),
                connection_id: "PRD".to_string(),
                ..Default::default()
            });
        }
        let form = Credential {
            id: "cred-1".to_string(),
            password: "new-secret".to_string(),
            ..Default::default()
        };
        assert!(matches!(
            update_credential(&store, "wrong", form),
            Err(CommandError::BadMasterPassword)
        ));
    }

    /// v5 Should #12：update_credential 必须真的调用 preserve_unmanaged_fields。
    /// 若删掉该调用行，编辑保存会丢掉表单不管理的 5 个字段，本用例失败。
    #[test]
    fn update_credential_call_site_preserves_unmanaged_fields() {
        let store = store_with_master("correct");
        let existing = Credential {
            id: "cred-1".to_string(),
            connection_id: "PRD".to_string(),
            script_path: Some("C:\\scripts\\auto.vbs".to_string()),
            uuid: "service-uuid".to_string(),
            favorite_order: Some(7),
            message_server_port: "3600".to_string(),
            created_at: chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
            ..Default::default()
        };
        {
            let mut s = store.lock().unwrap();
            s.credentials.push(existing.clone());
        }
        let form = Credential {
            id: "cred-1".to_string(),
            connection_id: "PRD".to_string(),
            password: "secret".to_string(),
            ..Default::default()
        };
        let updated = update_credential(&store, "correct", form).expect("update should succeed");
        assert_eq!(updated.script_path, existing.script_path);
        assert_eq!(updated.uuid, existing.uuid);
        assert_eq!(updated.favorite_order, existing.favorite_order);
        assert_eq!(updated.message_server_port, existing.message_server_port);
        assert_eq!(updated.created_at, existing.created_at);
    }
}
