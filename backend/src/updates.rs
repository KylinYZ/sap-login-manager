//! Checks the latest stable release of the project or a configured Gitee mirror.
use crate::{
    commands::{CmdResult, CommandError},
    https,
};
use semver::Version;
use serde::Deserialize;

pub const DEFAULT_GITHUB_URL: &str = "https://github.com/KylinYZ/sap-login-manager";
const MAX_RELEASE_BYTES: usize = 1024 * 1024;

pub enum Source {
    GitHub(Repo),
    Gitee(Repo),
}

impl Source {
    pub fn name(&self) -> &'static str {
        match self {
            Self::GitHub(_) => "GitHub",
            Self::Gitee(_) => "Gitee",
        }
    }

    pub fn github(input: &str) -> Option<Self> {
        Repo::parse(input, "github.com").map(Self::GitHub)
    }

    pub fn gitee(input: &str) -> Option<Self> {
        Repo::parse(input, "gitee.com").map(Self::Gitee)
    }

    pub fn url(&self) -> String {
        match self {
            Self::GitHub(repo) => format!("https://github.com/{}", repo.0),
            Self::Gitee(repo) => format!("https://gitee.com/{}", repo.0),
        }
    }
}

pub struct Repo(String);

impl Repo {
    fn parse(input: &str, host: &str) -> Option<Self> {
        let url = https::parse_url(input)?;
        if url.host_str() != Some(host) || url.port().is_some() || url.query().is_some() {
            return None;
        }
        let path = url.path().strip_prefix('/')?;
        let path = path.strip_suffix('/').unwrap_or(path);
        let (owner, repo) = path.split_once('/')?;
        fn valid_slug(segment: &str) -> bool {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
        }
        let repo = repo.strip_suffix(".git").unwrap_or(repo);
        if !valid_slug(owner) || !valid_slug(repo) || matches!(repo, "." | "..") {
            return None;
        }
        Some(Self(format!("{owner}/{repo}")))
    }
}

pub struct Release {
    pub version: Version,
    pub url: String,
}

#[derive(Deserialize)]
struct PublishedRelease {
    tag_name: String,
    // Gitee's latest release response omits this field.
    draft: Option<bool>,
    prerelease: bool,
}

pub fn check(source: &Source, current: &str) -> CmdResult<Option<Release>> {
    let api = match source {
        Source::GitHub(repo) => format!("https://api.github.com/repos/{}/releases/latest", repo.0),
        Source::Gitee(repo) => format!("https://gitee.com/api/v5/repos/{}/releases/latest", repo.0),
    };
    let url = https::parse_url(&api).ok_or_else(invalid_release)?;
    let bytes = https::download(&url, MAX_RELEASE_BYTES)?;
    compare_release(source, current, &bytes)
}

fn invalid_release() -> CommandError {
    CommandError::External("Invalid release metadata".into())
}

fn compare_release(source: &Source, current: &str, bytes: &[u8]) -> CmdResult<Option<Release>> {
    let release: PublishedRelease = serde_json::from_slice(bytes).map_err(|_| invalid_release())?;
    if release.draft == Some(true)
        || release.prerelease
        || (matches!(source, Source::GitHub(_)) && release.draft.is_none())
    {
        return Err(invalid_release());
    }
    let tag = release.tag_name;
    let version =
        Version::parse(tag.strip_prefix('v').unwrap_or(&tag)).map_err(|_| invalid_release())?;
    if !version.pre.is_empty() {
        return Err(invalid_release());
    }
    let current = Version::parse(current).map_err(|_| invalid_release())?;
    if !version.cmp_precedence(&current).is_gt() {
        return Ok(None);
    }
    // Build links from a verified tag and the selected repo, not arbitrary response URLs.
    let url = match source {
        Source::GitHub(_) => format!("{}/releases/tag/{tag}", source.url()),
        Source::Gitee(_) => format!("{}/releases", source.url()),
    };
    Ok(Some(Release { version, url }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_published_versions_and_uses_the_selected_repo() {
        let github = br#"{"tag_name":"v1.8.10","draft":false,"prerelease":false}"#;
        let source = Source::github(DEFAULT_GITHUB_URL).unwrap();
        let release = compare_release(&source, "1.8.2", github).unwrap().unwrap();
        assert_eq!(
            release.url,
            format!("{DEFAULT_GITHUB_URL}/releases/tag/v1.8.10")
        );
        for current in ["1.8.10", "1.8.10+local", "1.9.0"] {
            assert!(compare_release(&source, current, github).unwrap().is_none());
        }
        let gitee = Source::gitee("https://gitee.com/example/sap-manager.git").unwrap();
        let response =
            br#"{"tag_name":"v1.8.10","prerelease":false,"html_url":"https://example.invalid"}"#;
        let release = compare_release(&gitee, "1.8.2", response).unwrap().unwrap();
        assert_eq!(
            release.url,
            "https://gitee.com/example/sap-manager/releases"
        );
    }

    #[test]
    fn rejects_drafts_prereleases_and_nonversion_tags() {
        let source = Source::github(DEFAULT_GITHUB_URL).unwrap();
        for (tag, draft, prerelease) in [
            ("v2.0.0", true, false),
            ("v2.0.0-beta.1", false, true),
            ("v2.0.0-rc.1", false, false),
            ("../../other", false, false),
        ] {
            let json =
                serde_json::json!({"tag_name": tag, "draft": draft, "prerelease": prerelease});
            assert!(
                compare_release(&source, "1.8.2", &serde_json::to_vec(&json).unwrap()).is_err()
            );
        }
    }

    #[test]
    fn only_accepts_an_https_gitee_project_root() {
        for input in [
            "http://gitee.com/example/repo",
            "https://gitee.com.example.invalid/example/repo",
            "https://gitee.com:444/example/repo",
            "https://gitee.com/example/repo/releases",
            "https://gitee.com/example/repo?query=1",
            "https://gitee.com/example/%2f",
        ] {
            assert!(Source::gitee(input).is_none(), "accepted {input}");
        }
    }
}
