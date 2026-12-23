//! The user a run acts for: who asked for its current start
//! (`docs/plans/acp-user-credentials.md`, section 4). A run's ACP stages use
//! this user's own credentials.

use serde::{Deserialize, Serialize};

use crate::auth::IdpIdentity;

/// The user a run acts for, by identity and by the login shown for it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActingUser {
    pub identity: IdpIdentity,
    pub login:    String,
}

impl ActingUser {
    #[must_use]
    pub fn new(identity: IdpIdentity, login: impl Into<String>) -> Self {
        Self {
            identity,
            login: login.into(),
        }
    }
}
