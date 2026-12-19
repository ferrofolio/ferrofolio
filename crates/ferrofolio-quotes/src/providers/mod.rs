//! Built-in quote providers.

use std::sync::Arc;

use crate::Provider;

pub mod boerse_frankfurt;
pub mod yahoo;

/// Ids accepted in `FERROFOLIO_QUOTES_PROVIDERS`, in default order.
pub const KNOWN: [&str; 2] = [boerse_frankfurt::ID, yahoo::ID];

/// Base URLs, overridable for proxies and tests.
#[derive(Debug, Clone)]
pub struct Urls {
    pub boerse_frankfurt: String,
    pub yahoo: String,
}

impl Default for Urls {
    fn default() -> Self {
        Self {
            boerse_frankfurt: boerse_frankfurt::DEFAULT_URL.into(),
            yahoo: yahoo::DEFAULT_URL.into(),
        }
    }
}

/// Builds providers for the configured ids, keeping their order.
pub fn build(ids: &[String], urls: &Urls, http: reqwest::Client) -> Result<Vec<Arc<dyn Provider>>, String> {
    ids.iter()
        .map(|id| -> Result<Arc<dyn Provider>, String> {
            match id.as_str() {
                boerse_frankfurt::ID => Ok(Arc::new(boerse_frankfurt::BoerseFrankfurt::new(
                    http.clone(),
                    &urls.boerse_frankfurt,
                ))),
                yahoo::ID => Ok(Arc::new(yahoo::Yahoo::new(http.clone(), &urls.yahoo))),
                other => Err(format!(
                    "unknown quote provider {other:?}; known: {}",
                    KNOWN.join(", ")
                )),
            }
        })
        .collect()
}
