//! Who may do what to a project's releases.

use fabro_types::Principal;

/// An action on releases that a user can be allowed or refused, named by its
/// feature flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, strum::Display, strum::IntoStaticStr)]
pub enum ReleaseAction {
    /// Create and edit planned releases.
    #[strum(serialize = "releases.plan")]
    Plan,
    /// Cut a release, or cancel a cut.
    #[strum(serialize = "releases.cut")]
    Cut,
    /// Answer a release run's approval gate.
    #[strum(serialize = "releases.approve")]
    Approve,
    /// Start a rollback.
    #[strum(serialize = "releases.rollback")]
    Rollback,
    /// Change tracks and how they release.
    #[strum(serialize = "releases.manage")]
    Manage,
    /// Point a track at a branch other than the default one.
    #[strum(serialize = "releases.integration_branches")]
    IntegrationBranches,
}

/// Whether `principal` may do `action`: the one place that answers it.
///
/// Every signed-in user may do everything until users hold feature flags
/// (`docs/internal/user-flags-plan.md`); then the answer changes here and
/// the callers do not. Anything that is not a user may do nothing.
#[must_use]
pub fn permits(principal: &Principal, _action: ReleaseAction) -> bool {
    matches!(principal, Principal::User(_))
}

#[cfg(test)]
mod tests {
    use fabro_types::{AuthMethod, IdpIdentity, Principal, SystemActorKind};

    use super::{ReleaseAction, permits};

    #[test]
    fn every_signed_in_user_may_do_everything_and_nothing_else_may() {
        let user = |method| {
            Principal::user(
                IdpIdentity::new("https://github.com", "42").unwrap(),
                "ada".to_string(),
                method,
            )
        };
        let engine = Principal::System {
            system_kind: SystemActorKind::Engine,
        };
        for action in [
            ReleaseAction::Plan,
            ReleaseAction::Cut,
            ReleaseAction::Approve,
            ReleaseAction::Rollback,
            ReleaseAction::Manage,
            ReleaseAction::IntegrationBranches,
        ] {
            assert!(permits(&user(AuthMethod::DevToken), action), "{action}");
            assert!(permits(&user(AuthMethod::Github), action), "{action}");
            assert!(!permits(&engine, action), "{action}");
        }
        assert_eq!(ReleaseAction::Plan.to_string(), "releases.plan");
    }
}
