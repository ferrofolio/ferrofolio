//! Plugin interface of ferrofolio.
//!
//! A plugin is a directory in `/data/plugins/<id>/` with a `plugin.toml`
//! manifest. It is either a WebAssembly component loaded by the server
//! (`kind = "wasm"`) or a separate process the server talks to over JSON-RPC
//! (`kind = "sidecar"`), e.g. a wrapper around the Scalable Capital CLI.
//!
//! This first version defines the manifest and the data shapes. The WIT
//! interface for WASM plugins and the sidecar protocol follow in milestone M4.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod data;

/// Contents of `plugin.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Reverse-DNS style id, e.g. `io.github.someone.scalable`.
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    pub kind: PluginKind,
    /// Which data the plugin can deliver.
    pub provides: Vec<Capability>,
    #[serde(default)]
    pub permissions: Permissions,
    /// Settings the user fills in; the UI renders a form from this.
    #[serde(default)]
    pub settings: BTreeMap<String, Setting>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PluginKind {
    /// A `.wasm` component, path relative to the plugin directory.
    Wasm { module: String },
    /// A process started by the server, speaking JSON-RPC on stdin/stdout.
    Sidecar { command: Vec<String> },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Accounts,
    Balances,
    Transactions,
    Activities,
    Holdings,
    Prices,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Permissions {
    /// Hosts the plugin may reach over HTTPS. Empty means no network.
    #[serde(default)]
    pub network: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Setting {
    pub label: String,
    #[serde(rename = "type")]
    pub kind: SettingKind,
    #[serde(default)]
    pub required: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SettingKind {
    Text,
    /// Stored encrypted; never sent back to clients.
    Secret,
    Bool,
}

#[derive(Debug, thiserror::Error)]
pub enum ManifestError {
    #[error("plugin.toml is not valid: {0}")]
    Parse(#[from] toml::de::Error),
    #[error("plugin.toml: {0}")]
    Invalid(String),
}

impl Manifest {
    pub fn from_toml(src: &str) -> Result<Self, ManifestError> {
        let manifest: Manifest = toml::from_str(src)?;
        manifest.validate()?;
        Ok(manifest)
    }

    fn validate(&self) -> Result<(), ManifestError> {
        let parts: Vec<&str> = self.id.split('.').collect();
        let id_ok = parts.len() >= 2
            && parts.iter().all(|part| {
                !part.is_empty()
                    && part
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            });
        if !id_ok {
            return Err(ManifestError::Invalid(format!(
                "id {:?} must be reverse-DNS style, e.g. io.github.user.plugin",
                self.id
            )));
        }
        if self.provides.is_empty() {
            return Err(ManifestError::Invalid(
                "`provides` must list at least one capability".into(),
            ));
        }
        if let PluginKind::Sidecar { command } = &self.kind
            && command.is_empty()
        {
            return Err(ManifestError::Invalid(
                "sidecar `command` must not be empty".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCALABLE: &str = r#"
id = "io.github.ferrofolio.scalable"
name = "Scalable Capital"
version = "0.1.0"
provides = ["holdings", "balances"]

[kind]
type = "sidecar"
command = ["ferrofolio-scalable"]

[permissions]
network = []

[settings.profile]
label = "Scalable CLI profile"
type = "text"
"#;

    #[test]
    fn parses_a_sidecar_manifest() {
        let m = Manifest::from_toml(SCALABLE).unwrap();
        assert_eq!(
            m.kind,
            PluginKind::Sidecar {
                command: vec!["ferrofolio-scalable".into()]
            }
        );
        assert_eq!(m.provides, vec![Capability::Holdings, Capability::Balances]);
        assert_eq!(m.settings["profile"].kind, SettingKind::Text);
    }

    #[test]
    fn rejects_bad_ids_and_unknown_fields() {
        let bad_id = SCALABLE.replace("io.github.ferrofolio.scalable", "scalable");
        assert!(matches!(
            Manifest::from_toml(&bad_id),
            Err(ManifestError::Invalid(_))
        ));
        for id in [".", "..", "io..scalable", "io.github."] {
            let m = SCALABLE.replace("io.github.ferrofolio.scalable", id);
            assert!(Manifest::from_toml(&m).is_err(), "{id} must be rejected");
        }
        let unknown = format!("{SCALABLE}\nfoo = 1\n");
        assert!(Manifest::from_toml(&unknown).is_err());
    }
}
