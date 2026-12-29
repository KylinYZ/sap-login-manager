//! 凭据列表纯逻辑：排序方式、环境映射、分组命名与近期登录判断。
//!
//! 无 UI / 窗口依赖，仅依赖 backend 模型与 i18n——可独立单元测试。
//! 由 ui/main_page.rs 拆分而来（v1.5.9）。

use super::i18n::t;
use sap_backend::models::{Credential, Group};
use std::collections::HashSet;

pub(super) use sap_backend::storage::archived_group_ids;

pub(super) fn is_archived_connection(cred: &Credential, archived_ids: &HashSet<&str>) -> bool {
    cred.group_id.as_deref().is_some_and(|id| archived_ids.contains(id))
}

pub(super) fn retain_active_connections(credentials: &mut Vec<Credential>, groups: &[Group]) -> bool {
    let archived_ids = archived_group_ids(groups);
    let before = credentials.len();
    credentials.retain(|cred| !is_archived_connection(cred, &archived_ids));
    credentials.len() < before
}

/// 列表排序方式（置顶项恒定排最前）
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum SortBy {
    /// 默认：收藏 → 登录次数 → 最近登录
    #[default]
    Default,
    /// 登录次数降序
    Frequently,
    /// 最近登录降序
    Recent,
    /// 名称升序（不区分大小写）
    Name,
}

impl SortBy {
    pub(crate) fn label(&self) -> &'static str {
        match self {
            SortBy::Default => t("默认"),
            SortBy::Frequently => t("常用"),
            SortBy::Recent => t("最近登录"),
            SortBy::Name => t("名称"),
        }
    }
}

/// 是否在最近 N 天内登录过（「最近使用 / 最近登录」筛选共用）
pub(crate) fn within_recent_days(c: &Credential, days: u32) -> bool {
    c.last_login_at
        .is_some_and(|t| t > chrono::Utc::now() - chrono::Duration::days(days as i64))
}

/// 系统分组 ID → 环境字段值（与 Tauri 版 SYSTEM_GROUP_ENV 一致）
pub(crate) fn system_group_env(group_id: &str) -> Option<&'static str> {
    match group_id {
        "group-production" => Some("production"),
        "group-test" => Some("test"),
        "group-development" => Some("development"),
        "group-configuration" => Some("configuration"),
        _ => None,
    }
}

pub(crate) fn credential_in_group(
    c: &Credential,
    selected: Option<&str>,
    groups: &[Group],
    recent_days: u32,
) -> bool {
    match selected {
        None => true,
        Some("favorites") => c.is_favorite,
        Some("recent") => within_recent_days(c, recent_days),
        Some("") => sap_backend::storage::business_group(groups, c.group_id.as_deref()).is_none(),
        Some(gid) => c.group_id.as_deref() == Some(gid),
    }
}

/// 环境字段值 → 默认排序权重：配置→开发→测试→正式→未分组（未知/空归入末组）
pub(crate) fn env_rank(environment: &str) -> u8 {
    match environment {
        "configuration" => 0,
        "development" => 1,
        "test" => 2,
        "production" => 3,
        _ => 4,
    }
}

/// 搜索语法 env: 前缀的别名映射（其余原样匹配 environment 字段值）
pub(crate) fn env_alias(v: &str) -> String {
    match v {
        "生产" | "生产环境" | "Production" | "production" => "production",
        "测试" | "测试环境" | "Test" | "test" => "test",
        "开发" | "开发环境" | "Development" | "development" => "development",
        "配置" | "配置环境" | "Configuration" | "configuration" => "configuration",
        _ => v,
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cred_with(env: &str, days_ago_login: Option<i64>) -> Credential {
        Credential {
            environment: env.to_string(),
            last_login_at: days_ago_login.map(|d| chrono::Utc::now() - chrono::Duration::days(d)),
            ..Default::default()
        }
    }

    fn group(id: &str, name: &str) -> Group {
        Group {
            id: id.to_string(),
            group_name: name.to_string(),
            entries: vec![],
            is_system: id.starts_with("group-") && id != "group-default",
            is_default: id == "group-default",
            archived: false,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn archived_visibility_uses_group_membership_even_for_favorite_connections() {
        let mut archived = group("old-project", "旧项目");
        archived.archived = true;
        let mut protected = group("group-default", "默认");
        protected.archived = true;
        let groups = [archived, protected, group("active-project", "当前项目")];
        let ids = archived_group_ids(&groups);
        let mut cred = Credential {
            is_favorite: true,
            group_id: Some("old-project".into()),
            ..Default::default()
        };
        assert!(is_archived_connection(&cred, &ids));
        for group_id in [Some("group-default"), Some("active-project"), None] {
            cred.group_id = group_id.map(str::to_owned);
            assert!(!is_archived_connection(&cred, &ids));
        }
        let mut credentials = vec![
            cred,
            Credential { group_id: Some("old-project".into()), ..Default::default() },
        ];
        assert!(retain_active_connections(&mut credentials, &groups));
        assert_eq!(credentials.len(), 1);
        assert!(credentials[0].is_favorite);
    }

    #[test]
    fn env_rank_orders_configuration_first() {
        assert_eq!(env_rank("configuration"), 0);
        assert_eq!(env_rank("development"), 1);
        assert_eq!(env_rank("test"), 2);
        assert_eq!(env_rank("production"), 3);
        // 未知/空环境归入末组，权重高于 production
        assert!(env_rank("") > env_rank("production"));
        assert!(env_rank("staging") > env_rank("production"));
    }

    #[test]
    fn env_alias_maps_cn_and_en_aliases() {
        assert_eq!(env_alias("生产"), "production");
        assert_eq!(env_alias("生产环境"), "production");
        assert_eq!(env_alias("Production"), "production");
        assert_eq!(env_alias("测试"), "test");
        assert_eq!(env_alias("开发环境"), "development");
        assert_eq!(env_alias("配置"), "configuration");
        // 非别名原样返回
        assert_eq!(env_alias("custom-env"), "custom-env");
    }

    #[test]
    fn system_group_env_maps_system_group_ids() {
        assert_eq!(system_group_env("group-production"), Some("production"));
        assert_eq!(system_group_env("group-test"), Some("test"));
        assert_eq!(system_group_env("group-development"), Some("development"));
        assert_eq!(
            system_group_env("group-configuration"),
            Some("configuration")
        );
        // 默认分组与自定义分组不是环境分组
        assert_eq!(system_group_env("group-default"), None);
        assert_eq!(system_group_env("group-my-own"), None);
    }

    #[test]
    fn within_recent_days_filters_by_login_time() {
        // 1 天前登录 → 30 天窗口内
        assert!(within_recent_days(&cred_with("production", Some(1)), 30));
        // 60 天前登录 → 超出 30 天窗口
        assert!(!within_recent_days(&cred_with("production", Some(60)), 30));
        // 恰好卡在窗口边界内（29 天前）
        assert!(within_recent_days(&cred_with("production", Some(29)), 30));
        // 从未登录
        assert!(!within_recent_days(&cred_with("production", None), 30));
    }

    #[test]
    fn sort_by_labels_are_non_empty_and_distinct() {
        let labels = [
            SortBy::Default.label(),
            SortBy::Frequently.label(),
            SortBy::Recent.label(),
            SortBy::Name.label(),
        ];
        for l in labels {
            assert!(!l.is_empty(), "排序方式标签不能为空");
        }
        // 四种排序方式标签互不相同
        let mut sorted = labels;
        sorted.sort_unstable();
        for w in sorted.windows(2) {
            assert_ne!(w[0], w[1], "排序方式标签应互不相同");
        }
    }

    #[test]
    fn business_groups_keep_legacy_ungrouped_connections_visible() {
        let mut custom = group("custom", "A 事业部");
        custom.is_system = false;
        let groups = [custom, group("group-default", "默认"), group("group-test", "测试")];
        let mut c = cred_with("production", Some(1));
        c.is_favorite = true;
        c.group_id = Some("custom".into());
        for view in [None, Some("favorites"), Some("recent"), Some("custom")] {
            assert!(credential_in_group(&c, view, &groups, 30));
        }
        assert!(!credential_in_group(&c, Some(""), &groups, 30));
        for old_id in [None, Some(""), Some("group-default"), Some("group-test"), Some("missing")] {
            c.group_id = old_id.map(str::to_owned);
            assert!(credential_in_group(&c, Some(""), &groups, 30));
        }
    }
}
