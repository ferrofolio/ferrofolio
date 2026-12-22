//! Which build is running, and how it compares to the latest release.
//!
//! The build is described at compile time by `FERROFOLIO_BUILD_CHANNEL`,
//! `FERROFOLIO_BUILD_COMMIT`, `FERROFOLIO_BUILD_DATE` and
//! `FERROFOLIO_BUILD_PR`, which the Docker and Cloudflare builds set. A plain
//! `cargo build` is a `dev` build.

use serde::{Deserialize, Serialize};

#[cfg(feature = "openapi")]
use utoipa::ToSchema;

pub const REPOSITORY_URL: &str = "https://github.com/ferrofolio/ferrofolio";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum BuildChannel {
    /// A tagged release, e.g. the `:0.3.0` and `:latest` images.
    Release,
    /// The latest state of `main` (`:edge` images, the public demo).
    Edge,
    /// A pull request preview.
    Preview,
    /// Built locally.
    #[default]
    Dev,
}

impl BuildChannel {
    pub fn parse(value: &str) -> Self {
        match value.trim().to_ascii_lowercase().as_str() {
            "release" => Self::Release,
            "edge" => Self::Edge,
            "preview" => Self::Preview,
            _ => Self::Dev,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Release => "Release",
            Self::Edge => "Edge",
            Self::Preview => "Vorschau",
            Self::Dev => "Entwicklung",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct BuildInfo {
    /// The workspace version from `Cargo.toml`, e.g. `0.3.0`.
    pub version: String,
    pub channel: BuildChannel,
    /// Full commit id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    /// When it was built, RFC 3339.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    /// The pull request of a preview build.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<u32>,
}

impl BuildInfo {
    /// The build this crate was compiled in.
    pub fn current() -> Self {
        Self::from_parts(
            env!("CARGO_PKG_VERSION"),
            option_env!("FERROFOLIO_BUILD_CHANNEL"),
            option_env!("FERROFOLIO_BUILD_COMMIT"),
            option_env!("FERROFOLIO_BUILD_DATE"),
            option_env!("FERROFOLIO_BUILD_PR"),
        )
    }

    pub fn from_parts(
        version: &str,
        channel: Option<&str>,
        commit: Option<&str>,
        date: Option<&str>,
        pull_request: Option<&str>,
    ) -> Self {
        let present = |v: Option<&str>| v.map(str::trim).filter(|v| !v.is_empty()).map(str::to_owned);
        Self {
            version: version.to_owned(),
            channel: channel.map(BuildChannel::parse).unwrap_or_default(),
            commit: present(commit).filter(|c| c.chars().all(|ch| ch.is_ascii_hexdigit())),
            date: present(date),
            pull_request: present(pull_request).and_then(|p| p.parse().ok()),
        }
    }

    pub fn short_commit(&self) -> Option<&str> {
        self.commit.as_deref().map(|c| &c[..c.len().min(7)])
    }

    /// What the footer shows: `v0.3.0`, `a1b2c3d` or `PR 26`.
    pub fn label(&self) -> String {
        match (self.channel, self.pull_request, self.short_commit()) {
            (BuildChannel::Release, _, _) => format!("v{}", self.version),
            (BuildChannel::Preview, Some(pr), _) => format!("PR {pr}"),
            (BuildChannel::Edge | BuildChannel::Preview, None, Some(commit)) => commit.to_owned(),
            _ => format!("v{}-dev", self.version),
        }
    }

    /// The release, pull request or commit on GitHub that `label` names.
    pub fn url(&self) -> Option<String> {
        match (self.channel, self.pull_request, self.commit.as_deref()) {
            (BuildChannel::Release, _, _) => Some(format!("{REPOSITORY_URL}/releases/tag/v{}", self.version)),
            (BuildChannel::Preview, Some(pr), _) => Some(format!("{REPOSITORY_URL}/pull/{pr}")),
            (_, _, Some(commit)) => Some(format!("{REPOSITORY_URL}/commit/{commit}")),
            _ => None,
        }
    }

    /// An edge build still carries the version of the last release, although
    /// it is ahead of it.
    pub fn version_label(&self) -> String {
        match self.channel {
            BuildChannel::Edge => format!("nach v{}", self.version),
            _ => format!("v{}", self.version),
        }
    }

    /// Whether both were built from the same source: the same commit, or the
    /// same version when a local build does not know its commit.
    pub fn matches(&self, other: &Self) -> bool {
        match (&self.commit, &other.commit) {
            (Some(a), Some(b)) => a == b,
            _ => self.version == other.version,
        }
    }

    pub fn commit_url(&self) -> Option<String> {
        self.commit
            .as_deref()
            .map(|c| format!("{REPOSITORY_URL}/commit/{c}"))
    }

    /// Whether `latest` is a newer stable release than this build. Only
    /// release and edge builds are compared; previews and local builds
    /// never ask for an update.
    pub fn is_outdated_by(&self, latest: &str) -> bool {
        if !matches!(self.channel, BuildChannel::Release | BuildChannel::Edge) {
            return false;
        }
        match (parse_version(latest), parse_version(&self.version)) {
            (Some(latest), Some(own)) => latest > own,
            _ => false,
        }
    }
}

/// The newest stable release on GitHub.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(ToSchema))]
pub struct LatestRelease {
    /// Without the leading `v`, e.g. `0.4.0`.
    pub version: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub published_at: Option<String>,
}

/// `0.3.0` or `v0.3.0`; pre-releases and anything else give `None`.
pub fn parse_version(value: &str) -> Option<(u64, u64, u64)> {
    let mut parts = value.trim().trim_start_matches('v').split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let version = (next()?, next()?, next()?);
    parts.next().is_none().then_some(version)
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    fn build(channel: &str, pr: Option<&str>) -> BuildInfo {
        BuildInfo::from_parts(
            "0.3.0",
            Some(channel),
            Some(COMMIT),
            Some("2026-12-20T10:00:00Z"),
            pr,
        )
    }

    #[test]
    fn labels_and_links_follow_the_channel() {
        let release = build("release", None);
        assert_eq!(release.label(), "v0.3.0");
        assert_eq!(
            release.url().unwrap(),
            format!("{REPOSITORY_URL}/releases/tag/v0.3.0")
        );

        let edge = build("edge", None);
        assert_eq!(edge.label(), "0123456");
        assert_eq!(edge.url().unwrap(), format!("{REPOSITORY_URL}/commit/{COMMIT}"));

        let preview = build("preview", Some("26"));
        assert_eq!(preview.label(), "PR 26");
        assert_eq!(preview.url().unwrap(), format!("{REPOSITORY_URL}/pull/26"));

        let unknown_pr = build("preview", None);
        assert_eq!(unknown_pr.label(), "0123456");

        let dev = BuildInfo::from_parts("0.3.0", None, None, None, None);
        assert_eq!(dev.channel, BuildChannel::Dev);
        assert_eq!(dev.label(), "v0.3.0-dev");
        assert_eq!(dev.url(), None);
    }

    #[test]
    fn empty_and_malformed_parts_are_dropped() {
        let b = BuildInfo::from_parts("0.3.0", Some(""), Some("not-a-sha"), Some(" "), Some("x"));
        assert_eq!(b.channel, BuildChannel::Dev);
        assert_eq!((b.commit, b.date, b.pull_request), (None, None, None));
    }

    #[test]
    fn only_release_and_edge_builds_are_outdated() {
        assert!(build("release", None).is_outdated_by("v0.4.0"));
        assert!(build("edge", None).is_outdated_by("0.3.1"));
        assert!(!build("release", None).is_outdated_by("0.3.0"));
        assert!(!build("release", None).is_outdated_by("0.2.9"));
        assert!(!build("release", None).is_outdated_by("1.0.0-rc.1"));
        assert!(!build("preview", Some("26")).is_outdated_by("9.0.0"));
        assert!(!build("dev", None).is_outdated_by("9.0.0"));
    }

    #[test]
    fn builds_match_by_commit_whatever_their_channel() {
        let release = build("release", None);
        assert!(release.matches(&build("edge", None)));

        let mut other_commit = build("release", None);
        other_commit.commit = Some("fedcba9876543210".into());
        assert!(!release.matches(&other_commit));

        let dev = |version| BuildInfo::from_parts(version, None, None, None, None);
        assert!(release.matches(&dev("0.3.0")));
        assert!(!release.matches(&dev("0.2.0")));
    }

    #[test]
    fn edge_builds_are_not_labelled_as_a_release() {
        assert_eq!(build("release", None).version_label(), "v0.3.0");
        assert_eq!(build("edge", None).version_label(), "nach v0.3.0");
        assert_eq!(build("preview", Some("26")).version_label(), "v0.3.0");
        assert_eq!(build("dev", None).version_label(), "v0.3.0");
    }

    #[test]
    fn versions_compare_numerically() {
        assert!(parse_version("0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("v1.2.3"), Some((1, 2, 3)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }
}
