use serde::{Deserialize, Serialize};

/// A user's role on one portfolio. Every portfolio has exactly one owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub enum PortfolioRole {
    Viewer,
    Editor,
    Owner,
}

/// Something a member may want to do with a portfolio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Action {
    Read,
    EditData,
    RunSync,
    ManageConnections,
    ManageMembers,
    TransferOwnership,
    Delete,
}

impl PortfolioRole {
    pub fn allows(self, action: Action) -> bool {
        match action {
            Action::Read => true,
            Action::EditData | Action::RunSync => self >= Self::Editor,
            Action::ManageConnections
            | Action::ManageMembers
            | Action::TransferOwnership
            | Action::Delete => self == Self::Owner,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_are_ordered_by_power() {
        assert!(PortfolioRole::Viewer.allows(Action::Read));
        assert!(!PortfolioRole::Viewer.allows(Action::EditData));
        assert!(PortfolioRole::Editor.allows(Action::RunSync));
        assert!(!PortfolioRole::Editor.allows(Action::ManageMembers));
        assert!(PortfolioRole::Owner.allows(Action::Delete));
    }
}
