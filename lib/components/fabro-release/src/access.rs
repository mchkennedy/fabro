//! Who may do what to a project's releases.

use fabro_types::{AuthMethod, Principal};
use strum::VariantArray as _;

/// An action on releases that a user can be allowed or refused, named by its
/// feature flag.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    strum::Display,
    strum::IntoStaticStr,
    strum::VariantArray,
)]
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

impl ReleaseAction {
    /// The flag's name, such as `releases.plan`.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }

    /// Whether the action turns a feature on rather than using one. Such a
    /// flag is held by nobody until users hold flags, except the one user of
    /// a server signed in to with the dev token.
    #[must_use]
    pub fn is_feature(self) -> bool {
        matches!(self, Self::IntegrationBranches)
    }
}

/// Whether `principal` may do `action`: the one place that answers it.
///
/// Until users hold feature flags (`docs/internal/user-flags-plan.md`), every
/// signed-in user may do every action that uses releases, and only the user
/// of a server signed in to with the dev token may turn a feature on: that
/// server has one user, who can do everything. When flags arrive the answer
/// changes here and the callers do not. Anything that is not a user may do
/// nothing.
#[must_use]
pub fn permits(principal: &Principal, action: ReleaseAction) -> bool {
    let Principal::User(user) = principal else {
        return false;
    };
    !action.is_feature() || user.auth_method == AuthMethod::DevToken
}

/// The flags `principal` holds, in the order they are declared: what the web
/// app is told, so that it offers only what it may do.
#[must_use]
pub fn held_flags(principal: &Principal) -> Vec<ReleaseAction> {
    ReleaseAction::VARIANTS
        .iter()
        .copied()
        .filter(|action| permits(principal, *action))
        .collect()
}

#[cfg(test)]
mod tests {
    use fabro_types::{AuthMethod, IdpIdentity, Principal, SystemActorKind};
    use strum::VariantArray as _;

    use super::{ReleaseAction, held_flags, permits};

    fn user(method: AuthMethod) -> Principal {
        Principal::user(
            IdpIdentity::new("https://github.com", "42").unwrap(),
            "ada".to_string(),
            method,
        )
    }

    #[test]
    fn every_signed_in_user_may_use_releases_and_nothing_else_may() {
        let engine = Principal::System {
            system_kind: SystemActorKind::Engine,
        };
        for action in [
            ReleaseAction::Plan,
            ReleaseAction::Cut,
            ReleaseAction::Approve,
            ReleaseAction::Rollback,
            ReleaseAction::Manage,
        ] {
            assert!(permits(&user(AuthMethod::DevToken), action), "{action}");
            assert!(permits(&user(AuthMethod::Github), action), "{action}");
            assert!(!permits(&engine, action), "{action}");
        }
        assert_eq!(ReleaseAction::Plan.to_string(), "releases.plan");
    }

    #[test]
    fn only_the_dev_token_user_may_turn_integration_branches_on() {
        let action = ReleaseAction::IntegrationBranches;
        assert!(permits(&user(AuthMethod::DevToken), action));
        assert!(!permits(&user(AuthMethod::Github), action));
        assert!(!permits(
            &Principal::Webhook {
                delivery_id: "d1".to_string(),
            },
            action
        ));
        assert_eq!(action.as_str(), "releases.integration_branches");
    }

    #[test]
    fn the_flags_held_are_the_ones_permitted() {
        assert_eq!(
            held_flags(&user(AuthMethod::DevToken)),
            ReleaseAction::VARIANTS.to_vec()
        );
        let github = held_flags(&user(AuthMethod::Github));
        assert_eq!(github.len(), ReleaseAction::VARIANTS.len() - 1);
        assert!(!github.contains(&ReleaseAction::IntegrationBranches));
        assert!(
            held_flags(&Principal::System {
                system_kind: SystemActorKind::Engine,
            })
            .is_empty()
        );
    }
}
