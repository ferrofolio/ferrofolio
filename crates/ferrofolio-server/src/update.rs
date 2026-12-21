//! Looks up the latest stable release on GitHub, so the web UI can say when
//! an update is available. `FERROFOLIO_UPDATE_CHECK=false` turns it off.

use std::sync::RwLock;
use std::time::Duration;

use ferrofolio_types::version::{LatestRelease, parse_version};
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::app::AppState;

/// Drafts and pre-releases are not "latest" here.
pub const GITHUB_LATEST_RELEASE: &str = "https://api.github.com/repos/ferrofolio/ferrofolio/releases/latest";

const EVERY: Duration = Duration::from_secs(12 * 3600);
const RETRY: Duration = Duration::from_secs(3600);

#[derive(Default)]
pub struct Updates {
    latest: RwLock<Option<LatestRelease>>,
}

impl Updates {
    pub fn latest(&self) -> Option<LatestRelease> {
        self.latest.read().ok()?.clone()
    }

    fn set(&self, release: LatestRelease) {
        if let Ok(mut latest) = self.latest.write() {
            *latest = Some(release);
        }
    }
}

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    draft: bool,
}

fn release_from(github: GithubRelease) -> Option<LatestRelease> {
    if github.prerelease || github.draft {
        return None;
    }
    parse_version(&github.tag_name)?;
    Some(LatestRelease {
        version: github.tag_name.trim_start_matches('v').to_owned(),
        url: github.html_url,
        published_at: github.published_at,
    })
}

pub async fn fetch_latest(client: &reqwest::Client, url: &str) -> anyhow::Result<Option<LatestRelease>> {
    let res = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/vnd.github+json")
        .send()
        .await?;
    // No release published yet.
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let github: GithubRelease = res.error_for_status()?.json().await?;
    Ok(release_from(github))
}

pub fn spawn_checker(state: AppState) {
    if !state.config.update_check {
        info!("update check is off");
        return;
    }
    let client = match reqwest::Client::builder()
        .user_agent(concat!("ferrofolio/", env!("CARGO_PKG_VERSION")))
        .timeout(Duration::from_secs(20))
        .build()
    {
        Ok(client) => client,
        Err(e) => {
            warn!(error = %e, "update check disabled: no HTTP client");
            return;
        }
    };
    info!(url = %state.config.update_check_url, "checking for new releases twice a day");
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(30)).await;
        loop {
            let wait = match fetch_latest(&client, &state.config.update_check_url).await {
                Ok(Some(release)) => {
                    debug!(version = %release.version, "latest release");
                    state.updates.set(release);
                    EVERY
                }
                Ok(None) => EVERY,
                Err(e) => {
                    debug!(error = %e, "update check failed");
                    RETRY
                }
            };
            tokio::time::sleep(wait).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn github(tag: &str, prerelease: bool) -> GithubRelease {
        GithubRelease {
            tag_name: tag.into(),
            html_url: format!("https://github.com/ferrofolio/ferrofolio/releases/tag/{tag}"),
            published_at: Some("2026-12-20T10:00:00Z".into()),
            prerelease,
            draft: false,
        }
    }

    #[test]
    fn stable_releases_only() {
        let release = release_from(github("v0.4.0", false)).unwrap();
        assert_eq!(release.version, "0.4.0");
        assert!(release_from(github("v0.5.0", true)).is_none());
        assert!(release_from(github("nightly", false)).is_none());
    }
}
