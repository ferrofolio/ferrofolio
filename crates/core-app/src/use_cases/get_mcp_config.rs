// SPDX-License-Identifier: AGPL-3.0-only

//! Port of `ferrofolio/application/use_cases/get_mcp_config.py`.

use core_domain::mcp::McpConfig;

use crate::ports::{McpConfigPort, ReadError};

/// `GetMcpConfig`: the stored configuration of the MCP server.
#[derive(Debug, Clone, Copy)]
pub struct GetMcpConfig<'a> {
    config: &'a dyn McpConfigPort,
}

impl<'a> GetMcpConfig<'a> {
    pub fn new(config: &'a dyn McpConfigPort) -> Self {
        GetMcpConfig { config }
    }

    pub fn execute(&self) -> Result<McpConfig, ReadError> {
        self.config.get()
    }
}
