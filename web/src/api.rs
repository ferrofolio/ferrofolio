//! Talks to the ferrofolio backend. The API URL comes from `/config.json`,
//! which the web container writes at start-up from FERROFOLIO_API_URL.

use ferrofolio_types::SystemInfo;
use gloo_net::http::Request;
use serde::Deserialize;

#[derive(Debug, Clone, Deserialize)]
struct WebConfig {
    api_url: String,
}

async fn api_url() -> Result<String, String> {
    let cfg: WebConfig = Request::get("/config.json")
        .send()
        .await
        .map_err(|e| format!("config.json not reachable: {e}"))?
        .json()
        .await
        .map_err(|e| format!("config.json is invalid: {e}"))?;
    Ok(cfg.api_url.trim_end_matches('/').to_owned())
}

pub async fn system_info() -> Result<(String, SystemInfo), String> {
    let base = api_url().await?;
    let res = Request::get(&format!("{base}/api/v1/system"))
        .send()
        .await
        .map_err(|e| format!("backend at {base} not reachable: {e}"))?;
    if !res.ok() {
        return Err(format!("backend answered HTTP {}", res.status()));
    }
    let info = res
        .json()
        .await
        .map_err(|e| format!("unexpected answer from backend: {e}"))?;
    Ok((base, info))
}
