// SPDX-License-Identifier: AGPL-3.0-only

//! Ports of `ferrofolio/application/use_cases/update_mcp_config.py` and
//! `regenerate_mcp_token.py`.
//!
//! The token authorises MCP clients. It comes from the `TokenGenerator` port, a
//! CSPRNG in the server as `secrets.token_urlsafe(32)` in Python, is returned to
//! the user, who copies it into a client, and is never logged.

use core_domain::mcp::{McpCategoryAccess, McpConfig, McpToolCategory};
use indexmap::IndexMap;

use crate::ports::{McpConfigStore, TokenGenerator};
use crate::use_cases::Refusal;

/// `UpdateMcpConfigRequest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateMcpConfigRequest {
    pub enabled: bool,
    pub read_only: bool,
    /// The categories in the order of the request, as pydantic builds the dict.
    pub category_access: Option<IndexMap<McpToolCategory, McpCategoryAccess>>,
}

/// `UpdateMcpConfig`.
#[derive(Debug, Clone, Copy)]
pub struct UpdateMcpConfig<'a> {
    pub configs: &'a dyn McpConfigStore,
    pub tokens: &'a dyn TokenGenerator,
}

impl UpdateMcpConfig<'_> {
    /// The new configuration: a token is created when the server is enabled
    /// without one, and the categories of the request replace or extend the
    /// stored ones, as `{**current, **request}` does.
    pub fn execute(&self, request: UpdateMcpConfigRequest) -> Result<McpConfig, Refusal> {
        let current = self.configs.get()?;
        let token = match current.token {
            Some(token) if !token.is_empty() => Some(token),
            _ if request.enabled => Some(self.tokens.token_urlsafe()?),
            kept => kept,
        };
        let mut category_access = current.category_access;
        // `IndexMap::insert` keeps a key's place and replaces its value, as a dict.
        category_access.extend(request.category_access.unwrap_or_default());
        let config = McpConfig {
            enabled: request.enabled,
            read_only: request.read_only,
            token,
            category_access,
        };
        self.configs.save(&config)?;
        Ok(config)
    }
}

/// `RegenerateMcpToken`.
#[derive(Debug, Clone, Copy)]
pub struct RegenerateMcpToken<'a> {
    pub configs: &'a dyn McpConfigStore,
    pub tokens: &'a dyn TokenGenerator,
}

impl RegenerateMcpToken<'_> {
    /// The stored configuration with a new token.
    pub fn execute(&self) -> Result<McpConfig, Refusal> {
        let current = self.configs.get()?;
        let config = McpConfig {
            token: Some(self.tokens.token_urlsafe()?),
            ..current
        };
        self.configs.save(&config)?;
        Ok(config)
    }
}
