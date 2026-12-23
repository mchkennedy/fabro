//! Petri's `SecretProvider` over Fabro's vault.
//!
//! A run's commands reach a secret as a `{"$secret": "NAME"}` reference
//! that Petri resolves at spawn, straight into the child's environment; the
//! value never enters a record. Resolving a secret registers it with the
//! run's masker, and every record and log line is masked before it is
//! appended, so a value that was resolved cannot appear in `petri_records`.
//! This provider is what makes the vault the place those names resolve
//! from, in the worker (over the vault snapshot the worker loads from the
//! server storage) and in the server process under its test override.
//!
//! Only `Token` entries resolve, as the legacy runner resolves
//! `{{ secrets.NAME }}` (`fabro_auth::vault_get_token`): an OAuth record
//! or a file-shaped secret is not a value a command's environment should
//! carry, so such a name is unknown here.
//!
//! A run that acts for a user also answers `acp-user:<agent>:<ENV>`, the
//! references its ACP agent catalog gives each credential slot, from that
//! user's stored values as they were when the worker started
//! ([`VaultSecrets::for_run`]). A value added or removed while the worker
//! runs takes effect at the run's next start.
//!
//! [`SecretProvider::register`] is served: a human gate's sensitive answer
//! is registered under `answer:<question id>` before its reference is
//! delivered, and lives as long as the provider, which is the run.

use std::collections::BTreeMap;
use std::sync::Arc;

use fabro_types::acp_availability::user_credential_secret_name;
use fabro_types::{AcpAgentId, SecretType};
use fabro_vault::Vault;
use petri_runtime::executor::{MapSecrets, Masker, Secret, SecretError, SecretProvider};

/// The vault's token entries, as Petri's secret provider for one run.
pub struct VaultSecrets {
    inner: MapSecrets,
}

impl VaultSecrets {
    /// A provider over the vault's `Token` entries as they are now: the
    /// worker holds a snapshot, so a later change to the vault is not seen
    /// by a running run, as with the legacy runner.
    #[must_use]
    pub fn from_vault(vault: &Vault) -> Self {
        Self::for_run(vault, &BTreeMap::new())
    }

    /// A provider over the vault's `Token` entries and the acting user's
    /// ACP credentials, both as they are now: each stored value answers
    /// `acp-user:<agent>:<ENV>`.
    #[must_use]
    pub fn for_run(
        vault: &Vault,
        acting_user_credentials: &BTreeMap<AcpAgentId, BTreeMap<String, String>>,
    ) -> Self {
        let credentials = acting_user_credentials
            .iter()
            .flat_map(|(agent, values)| {
                values.iter().map(move |(env, value)| {
                    (user_credential_secret_name(agent.as_str(), env), value)
                })
            })
            .collect::<Vec<_>>();
        let pairs = vault
            .entries()
            .iter()
            .filter(|(_, entry)| entry.secret_type == SecretType::Token)
            .map(|(name, entry)| (name.as_str(), entry.value.as_str()))
            .chain(
                credentials
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str())),
            )
            .collect::<Vec<_>>();
        Self::from_pairs(&pairs)
    }

    /// A provider over the given names and values.
    #[must_use]
    pub fn from_pairs(pairs: &[(&str, &str)]) -> Self {
        Self {
            inner: MapSecrets::from_pairs(pairs),
        }
    }
}

impl SecretProvider for VaultSecrets {
    fn resolve(&self, name: &str) -> Result<Secret, SecretError> {
        self.inner.resolve(name)
    }

    fn register(&self, name: &str, value: &str) -> Result<(), SecretError> {
        self.inner.register(name, value)
    }

    fn masker(&self) -> Masker {
        self.inner.masker()
    }
}

/// A shared provider, installed on a runtime that takes its provider by
/// value: the run's engine assembly holds the provider as a trait object
/// so a caller can hand in any implementation.
pub struct SharedSecrets(pub Arc<dyn SecretProvider>);

impl SecretProvider for SharedSecrets {
    fn resolve(&self, name: &str) -> Result<Secret, SecretError> {
        self.0.resolve(name)
    }

    fn register(&self, name: &str, value: &str) -> Result<(), SecretError> {
        self.0.register(name, value)
    }

    fn masker(&self) -> Masker {
        self.0.masker()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn vault() -> Vault {
        let mut vault = Vault::from_entries(HashMap::new());
        vault
            .set("TOKEN", "hunter2-hunter2", SecretType::Token, None)
            .expect("a detached vault takes an entry");
        vault
            .set(
                "OAUTH",
                r#"{"access_token":"oauth-secret-value"}"#,
                SecretType::Oauth,
                None,
            )
            .expect("a detached vault takes an entry");
        vault
    }

    #[test]
    fn a_token_entry_resolves_and_is_masked_afterwards() {
        let secrets = VaultSecrets::from_vault(&vault());
        let masker = secrets.masker();
        assert!(
            !masker.contains_secret("hunter2-hunter2"),
            "nothing resolved yet"
        );
        let secret = secrets.resolve("TOKEN").expect("the token resolves");
        assert_eq!(secret.expose(), "hunter2-hunter2");
        assert_eq!(masker.mask("got hunter2-hunter2"), "got ***");
    }

    #[test]
    fn a_non_token_entry_and_an_unknown_name_are_unknown() {
        let secrets = VaultSecrets::from_vault(&vault());
        assert!(matches!(
            secrets.resolve("OAUTH"),
            Err(SecretError::Unknown(name)) if name == "OAUTH"
        ));
        assert!(matches!(
            secrets.resolve("MISSING"),
            Err(SecretError::Unknown(name)) if name == "MISSING"
        ));
    }

    #[test]
    fn a_dynamic_secret_registers_once_and_masks_at_once() {
        let secrets = VaultSecrets::from_vault(&vault());
        secrets
            .register("answer:gate#3", "sensitive-answer")
            .expect("a new name registers");
        assert_eq!(
            secrets.masker().mask("said sensitive-answer"),
            "said ***",
            "registration feeds the masker before any resolution"
        );
        assert_eq!(
            secrets
                .resolve("answer:gate#3")
                .expect("registered")
                .expose(),
            "sensitive-answer"
        );
        assert!(matches!(
            secrets.register("TOKEN", "shadow"),
            Err(SecretError::Duplicate(_))
        ));
    }

    #[test]
    fn a_shared_provider_delegates() {
        let shared = SharedSecrets(Arc::new(VaultSecrets::from_vault(&vault())));
        assert_eq!(
            shared.resolve("TOKEN").expect("resolves").expose(),
            "hunter2-hunter2"
        );
        assert!(shared.masker().contains_secret("hunter2-hunter2"));
    }

    #[test]
    fn the_acting_users_credentials_answer_their_slot_references_and_are_masked() {
        let credentials = BTreeMap::from([(
            AcpAgentId::new("claude".to_string()).expect("an agent id"),
            BTreeMap::from([(
                "CLAUDE_CODE_OAUTH_TOKEN".to_string(),
                "alice-token-value".to_string(),
            )]),
        )]);
        let secrets = VaultSecrets::for_run(&vault(), &credentials);
        let secret = secrets
            .resolve("acp-user:claude:CLAUDE_CODE_OAUTH_TOKEN")
            .expect("the slot reference resolves");
        assert_eq!(secret.expose(), "alice-token-value");
        assert!(secrets.masker().contains_secret("alice-token-value"));
        assert!(
            secrets
                .resolve("acp-user:other:CLAUDE_CODE_OAUTH_TOKEN")
                .is_err(),
            "another agent's slot is not answered"
        );
        assert!(secrets.resolve("TOKEN").is_ok(), "the vault still answers");
    }
}
