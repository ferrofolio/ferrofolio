// SPDX-License-Identifier: AGPL-3.0-only

//! The MCP configuration, the types of `ferrofolio/domain/mcp.py` its reading
//! needs.

use crate::str_enum::str_enum;
use indexmap::IndexMap;

str_enum! {
    /// `McpToolCategory`: the groups of MCP tools a user can switch on and off.
    pub enum McpToolCategory {
        Positions = "positions",
        Transactions = "transactions",
        ActivityLabels = "activity_labels",
        Budget = "budget",
        Crypto = "crypto",
        RealEstate = "real_estate",
        MarketData = "market_data",
        Calculators = "calculators",
        Connections = "connections",
    }
}

/// `McpCategoryAccess`: whether the tools of a category may read and write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpCategoryAccess {
    pub read_enabled: bool,
    pub write_enabled: bool,
}

impl Default for McpCategoryAccess {
    fn default() -> Self {
        McpCategoryAccess {
            read_enabled: true,
            write_enabled: true,
        }
    }
}

/// `McpConfig`. The token authorizes MCP clients and is returned to the user, who
/// copies it into a client, but never logged.
#[derive(Clone, PartialEq, Eq)]
pub struct McpConfig {
    pub enabled: bool,
    pub read_only: bool,
    pub token: Option<String>,
    pub category_access: IndexMap<McpToolCategory, McpCategoryAccess>,
}

impl Default for McpConfig {
    fn default() -> Self {
        McpConfig {
            enabled: false,
            read_only: true,
            token: None,
            category_access: IndexMap::new(),
        }
    }
}

impl std::fmt::Debug for McpConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpConfig")
            .field("enabled", &self.enabled)
            .field("read_only", &self.read_only)
            .field("token", &self.token.as_ref().map(|_| "<set>"))
            .field("category_access", &self.category_access)
            .finish()
    }
}
