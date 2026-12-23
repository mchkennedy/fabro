//! Server-managed ACP agent catalog domain model.
//!
//! These types describe ACP agent definitions that are stored once on a Fabro
//! server and referenced by id from run settings (`[run.agent.acp] id`). They
//! are persistence-independent: the durable storage lives in the
//! `fabro-acp-agent-store` crate, which persists `id` and a content-hash
//! `revision` alongside the definition fields.
//!
//! Read APIs do not return [`AcpAgentDefinition`] directly. They return
//! [`AcpAgentView`], a value-omitting projection that carries only the *names*
//! of the agent's environment variables (`env_keys`), so stored secret-bearing
//! values are never sent back to a client.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use strum::{Display, EnumString, IntoStaticStr};

use crate::AgentBackend;
use crate::settings::run::{AcpAgentCatalogEntry, AcpStdioConfig};

/// A server-managed ACP agent definition.
///
/// This is the internal/persistence model and carries the environment's
/// values; it is not serialized to clients. Read APIs return [`AcpAgentView`]
/// instead.
#[derive(Debug, Clone, PartialEq)]
pub struct AcpAgentDefinition {
    pub id:       AcpAgentId,
    /// The content hash of [`Self::fields`]. Detected options are not part
    /// of it: detecting an agent's options does not change its revision.
    pub revision: AcpAgentRevision,
    pub fields:   AcpAgentFields,
    /// What the agent offered when its options were last detected.
    pub detected: Option<AcpAgentOptions>,
}

impl AcpAgentDefinition {
    /// The agent as the settings resolver reads it to replace
    /// `[run.agent.acp] id`: how it starts, and its defaults.
    #[must_use]
    pub fn catalog_entry(&self) -> AcpAgentCatalogEntry {
        let mut command = self.fields.command.iter().cloned();
        AcpAgentCatalogEntry {
            config:           AcpStdioConfig {
                command: command.next().unwrap_or_default(),
                args:    command.collect(),
                env:     self.fields.env.clone(),
            },
            model:            self.fields.model.clone(),
            reasoning_effort: self.fields.reasoning_effort.clone(),
            read_only_mode:   self.fields.read_only_mode.clone(),
            credential_env:   self.fields.credential_env.clone(),
        }
    }
}

/// What a definition is made of besides its id: the fields a write supplies
/// (after a replace's preserved environment values are merged in) and the
/// revision hashes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpAgentFields {
    pub display_name:     String,
    pub description:      Option<String>,
    /// Program and arguments that start the agent over stdio.
    pub command:          Vec<String>,
    /// Environment variables for the agent process. Shared by every run;
    /// never a known account credential (`fabro_static`).
    pub env:              BTreeMap<String, String>,
    pub model:            Option<String>,
    pub reasoning_effort: Option<String>,
    pub read_only_mode:   Option<String>,
    /// The names of the environment variables that carry the account
    /// credential: slots each user fills with their own value. Absent from
    /// the revision's bytes when empty, so an agent from before slots
    /// existed keeps its revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_env:   Vec<String>,
    /// Whether the agent signs in to an account per user, or needs none.
    #[serde(default, skip_serializing_if = "AcpCredentialMode::is_per_user")]
    pub credentials:      AcpCredentialMode,
}

/// How an ACP agent is given an account. The wire type behind the OpenAPI
/// `AcpCredentialMode` schema.
#[derive(
    Debug,
    Clone,
    Copy,
    Default,
    PartialEq,
    Eq,
    Hash,
    Serialize,
    Deserialize,
    Display,
    EnumString,
    IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AcpCredentialMode {
    /// Each user stores their own values for the agent's `credential_env`
    /// slots; a run uses the acting user's.
    #[default]
    PerUser,
    /// The agent needs no account (a local model behind ACP).
    None,
}

impl AcpCredentialMode {
    #[must_use]
    pub fn is_per_user(&self) -> bool {
        matches!(self, Self::PerUser)
    }

    #[must_use]
    pub fn as_str(self) -> &'static str {
        self.into()
    }
}

/// Fields supplied when creating a new definition. Carries an `id` but no
/// `revision` (the store derives it). The wire type behind the OpenAPI
/// `CreateAcpAgentRequest` schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentDraft {
    pub id:               AcpAgentId,
    pub display_name:     String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description:      Option<String>,
    pub command:          Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model:            Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_mode:   Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env:              BTreeMap<String, String>,
    /// The names of the variables that carry the account credential.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_env:   Vec<String>,
    #[serde(default, skip_serializing_if = "AcpCredentialMode::is_per_user")]
    pub credentials:      AcpCredentialMode,
}

impl From<AcpAgentDraft> for (AcpAgentId, AcpAgentFields) {
    fn from(value: AcpAgentDraft) -> Self {
        (value.id, AcpAgentFields {
            display_name:     value.display_name,
            description:      value.description,
            command:          value.command,
            env:              value.env,
            model:            value.model,
            reasoning_effort: value.reasoning_effort,
            read_only_mode:   value.read_only_mode,
            credential_env:   value.credential_env,
            credentials:      value.credentials,
        })
    }
}

/// Fields supplied when replacing an existing definition. The id is fixed by
/// the path and the revision is supplied separately for optimistic
/// concurrency, so neither appears here. The wire type behind the OpenAPI
/// `ReplaceAcpAgentRequest` schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentReplace {
    pub display_name:      String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description:       Option<String>,
    pub command:           Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model:             Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort:  Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_mode:    Option<String>,
    /// New environment variables. Values are stored and never returned.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env:               BTreeMap<String, String>,
    /// Names of stored variables to keep with their stored values. A name
    /// also in `env` takes the new value; stored variables named in neither
    /// are removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub preserve_env_keys: Vec<String>,
    /// The names of the variables that carry the account credential.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub credential_env:    Vec<String>,
    #[serde(default, skip_serializing_if = "AcpCredentialMode::is_per_user")]
    pub credentials:       AcpCredentialMode,
}

impl AcpAgentReplace {
    /// The definition fields this replacement makes of an agent whose stored
    /// environment is `stored_env`: `env` as given, plus the stored value of
    /// every name in `preserve_env_keys` that `env` does not set. A preserved
    /// name the agent does not store is ignored.
    #[must_use]
    pub fn into_fields(self, stored_env: &BTreeMap<String, String>) -> AcpAgentFields {
        let mut env = self.env;
        for key in self.preserve_env_keys {
            if let Some(value) = stored_env.get(&key) {
                env.entry(key).or_insert_with(|| value.clone());
            }
        }
        AcpAgentFields {
            display_name: self.display_name,
            description: self.description,
            command: self.command,
            env,
            model: self.model,
            reasoning_effort: self.reasoning_effort,
            read_only_mode: self.read_only_mode,
            credential_env: self.credential_env,
            credentials: self.credentials,
        }
    }
}

/// The read-side projection of a definition returned by catalog read APIs:
/// the definition with its environment's values replaced by the sorted
/// `env_keys` name list. This is the wire type behind the OpenAPI `AcpAgent`
/// schema (reused by `fabro-api` via `with_replacement`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentView {
    pub id:               AcpAgentId,
    pub revision:         AcpAgentRevision,
    pub display_name:     String,
    pub description:      Option<String>,
    pub command:          Vec<String>,
    pub model:            Option<String>,
    pub reasoning_effort: Option<String>,
    pub read_only_mode:   Option<String>,
    pub env_keys:         Vec<String>,
    /// The credential slots each user fills, by variable name.
    pub credential_env:   Vec<String>,
    pub credentials:      AcpCredentialMode,
    pub detected:         Option<AcpAgentOptions>,
}

impl From<&AcpAgentDefinition> for AcpAgentView {
    fn from(value: &AcpAgentDefinition) -> Self {
        Self {
            id:               value.id.clone(),
            revision:         value.revision.clone(),
            display_name:     value.fields.display_name.clone(),
            description:      value.fields.description.clone(),
            command:          value.fields.command.clone(),
            model:            value.fields.model.clone(),
            reasoning_effort: value.fields.reasoning_effort.clone(),
            read_only_mode:   value.fields.read_only_mode.clone(),
            // A `BTreeMap`'s keys are already sorted.
            env_keys:         value.fields.env.keys().cloned().collect(),
            credential_env:   value.fields.credential_env.clone(),
            credentials:      value.fields.credentials,
            detected:         value.detected.clone(),
        }
    }
}

impl From<AcpAgentDefinition> for AcpAgentView {
    fn from(value: AcpAgentDefinition) -> Self {
        Self::from(&value)
    }
}

/// The models, reasoning efforts and session modes an ACP agent offered when
/// it was started in a sandbox. The wire type behind the OpenAPI
/// `AcpAgentOptions` schema.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentOptions {
    pub detected_at:              DateTime<Utc>,
    /// The environment whose sandbox the agent was started in.
    pub environment_id:           String,
    /// The ACP protocol version the agent answered with.
    pub protocol_version:         u64,
    pub models:                   Vec<AcpAgentOptionValue>,
    /// The model the agent starts on by itself.
    pub current_model:            Option<String>,
    /// The efforts the agent offers on its starting model.
    pub reasoning_efforts:        Vec<AcpAgentOptionValue>,
    pub current_reasoning_effort: Option<String>,
    pub modes:                    Vec<AcpAgentOptionValue>,
}

/// One value an ACP agent offers for an option. The wire type behind the
/// OpenAPI `AcpAgentOptionValue` schema.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AcpAgentOptionValue {
    /// The value to configure.
    pub value:       String,
    /// The agent's label for the value.
    pub name:        String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The agent's group label for the value, when it groups its values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group:       Option<String>,
}

/// The server's default run agent as the web UI stored it: the backend runs
/// use when the project and workflow name none, and the catalog agent they
/// run on `acp`. It overlays `[run.agent]` of `settings.toml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunAgentDefaultSetting {
    pub backend:      AgentBackend,
    /// Required on `acp`; on `api` it keeps an agent ready for nodes that
    /// name `backend="acp"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acp_agent_id: Option<AcpAgentId>,
}

/// Validation errors for ACP agent domain fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AcpAgentValidationError {
    InvalidAcpAgentId {
        value: String,
    },
    EmptyName,
    EmptyCommand,
    InvalidEnvName {
        name: String,
    },
    BlankValue {
        field: &'static str,
    },
    /// A known account credential is set in the agent's shared `env`.
    CredentialInEnv {
        name: String,
    },
    /// A credential slot is also set in the agent's shared `env`.
    SlotInEnv {
        name: String,
    },
    /// A credential slot is named twice.
    DuplicateSlot {
        name: String,
    },
}

impl fmt::Display for AcpAgentValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidAcpAgentId { value } => {
                write!(
                    f,
                    "acp agent id {value:?} must match [a-z0-9][a-z0-9-]{{0,62}}"
                )
            }
            Self::EmptyName => f.write_str("acp agent display name must not be empty"),
            Self::EmptyCommand => f.write_str("acp agent command must name a program to start"),
            Self::InvalidEnvName { name } => {
                write!(
                    f,
                    "acp agent environment variable name {name:?} must not be empty or contain \
                     `=` or whitespace"
                )
            }
            Self::BlankValue { field } => {
                write!(f, "acp agent {field} must not be blank when set")
            }
            Self::CredentialInEnv { name } => write!(
                f,
                "acp agent env must not set {name}: it is an account credential, which each user \
                 stores for themselves. Name it in credential_env instead"
            ),
            Self::SlotInEnv { name } => write!(
                f,
                "acp agent credential slot {name} must not also be set in env"
            ),
            Self::DuplicateSlot { name } => {
                write!(f, "acp agent credential slot {name} is named twice")
            }
        }
    }
}

impl std::error::Error for AcpAgentValidationError {}

/// An ACP agent id: lowercase and matches `^[a-z0-9][a-z0-9-]{0,62}$`, the
/// pattern MCP server ids follow.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AcpAgentId(String);

impl AcpAgentId {
    pub fn new(value: impl Into<String>) -> Result<Self, AcpAgentValidationError> {
        let value = value.into();
        if is_valid_acp_agent_id(&value) {
            Ok(Self(value))
        } else {
            Err(AcpAgentValidationError::InvalidAcpAgentId { value })
        }
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AcpAgentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AcpAgentId {
    type Err = AcpAgentValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        Self::new(value)
    }
}

impl Serialize for AcpAgentId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AcpAgentId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(D::Error::custom)
    }
}

/// A revision: lowercase SHA-256 hex of a definition's canonical bytes. Used
/// as an ETag for optimistic concurrency.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct AcpAgentRevision(String);

impl AcpAgentRevision {
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(hex::encode(Sha256::digest(bytes)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for AcpAgentRevision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for AcpAgentRevision {
    type Err = AcpAgentRevisionParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value.to_string()))
        } else {
            Err(AcpAgentRevisionParseError(value.to_string()))
        }
    }
}

impl Serialize for AcpAgentRevision {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for AcpAgentRevision {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        value.parse().map_err(D::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpAgentRevisionParseError(String);

impl fmt::Display for AcpAgentRevisionParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid acp agent revision: {:?}", self.0)
    }
}

impl std::error::Error for AcpAgentRevisionParseError {}

fn is_env_name(name: &str) -> bool {
    !name.is_empty() && !name.contains(|ch: char| ch == '=' || ch.is_whitespace())
}

/// Validate how a definition's fields carry credentials, on every write (the
/// API and `settings.toml` reconciliation): a slot is named once and is not
/// also in `env`, and `env` sets no known account credential, whatever
/// `credentials` says. A stored definition from before slots existed is not
/// held to this when it is loaded; the upgrade moves such values to slots.
pub fn validate_acp_agent_credentials(
    fields: &AcpAgentFields,
) -> Result<(), AcpAgentValidationError> {
    let mut seen = std::collections::BTreeSet::new();
    for name in &fields.credential_env {
        if !seen.insert(name) {
            return Err(AcpAgentValidationError::DuplicateSlot { name: name.clone() });
        }
        if fields.env.contains_key(name) {
            return Err(AcpAgentValidationError::SlotInEnv { name: name.clone() });
        }
    }
    if let Some(name) = fields
        .env
        .keys()
        .find(|name| fabro_static::is_acp_credential_env_name(name))
    {
        return Err(AcpAgentValidationError::CredentialInEnv { name: name.clone() });
    }
    Ok(())
}

/// Move every known account credential out of an agent's `env` into its
/// `credential_env`, returning the values that were in `env`. The upgrade
/// check and `settings.toml` reconciliation use it, so both apply the same
/// rule.
pub fn take_shared_credentials(
    env: &mut BTreeMap<String, String>,
    credential_env: &mut Vec<String>,
) -> BTreeMap<String, String> {
    let names: Vec<String> = env
        .keys()
        .filter(|name| fabro_static::is_acp_credential_env_name(name))
        .cloned()
        .collect();
    let mut taken = BTreeMap::new();
    for name in names {
        if let Some(value) = env.remove(&name) {
            if !credential_env.contains(&name) {
                credential_env.push(name.clone());
            }
            taken.insert(name, value);
        }
    }
    taken
}

fn is_valid_acp_agent_id(value: &str) -> bool {
    let mut bytes = value.bytes();
    let Some(first) = bytes.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return false;
    }
    if value.len() > 63 {
        return false;
    }
    bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
}

/// Validate the structural invariants of a definition's fields: a non-empty
/// name, a command with a program to start, well-formed environment variable
/// names, and no blank `model`, `reasoning_effort` or `read_only_mode`. It
/// does not check that the model or effort is one the agent offers (only the
/// agent knows), nor reject credential-looking environment values.
pub fn validate_acp_agent_fields(fields: &AcpAgentFields) -> Result<(), AcpAgentValidationError> {
    if fields.display_name.trim().is_empty() {
        return Err(AcpAgentValidationError::EmptyName);
    }
    if fields
        .command
        .first()
        .is_none_or(|program| program.trim().is_empty())
    {
        return Err(AcpAgentValidationError::EmptyCommand);
    }
    if let Some(name) = fields
        .env
        .keys()
        .chain(&fields.credential_env)
        .find(|name| !is_env_name(name))
    {
        return Err(AcpAgentValidationError::InvalidEnvName { name: name.clone() });
    }
    for (field, value) in [
        ("model", &fields.model),
        ("reasoning_effort", &fields.reasoning_effort),
        ("read_only_mode", &fields.read_only_mode),
    ] {
        if value
            .as_deref()
            .is_some_and(|value| value.trim().is_empty())
        {
            return Err(AcpAgentValidationError::BlankValue { field });
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> AcpAgentFields {
        AcpAgentFields {
            display_name: "Claude".to_string(),
            command: vec!["claude-agent-acp".to_string(), "--stdio".to_string()],
            env: BTreeMap::from([("KEY".to_string(), "secret".to_string())]),
            model: Some("opus".to_string()),
            ..AcpAgentFields::default()
        }
    }

    #[test]
    fn acp_agent_id_validation_matches_the_mcp_server_id_pattern() {
        for good in ["a", "a-1", "0", "claude-code"] {
            assert!(good.parse::<AcpAgentId>().is_ok(), "{good}");
        }
        for bad in ["A", "a_1", "-a", "", &"a".repeat(64)] {
            assert!(bad.parse::<AcpAgentId>().is_err(), "{bad}");
        }
    }

    #[test]
    fn revision_is_lowercase_sha256_hex() {
        let revision = AcpAgentRevision::from_bytes(b"hello");
        assert_eq!(
            revision.to_string(),
            "2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
        assert!(revision.to_string().parse::<AcpAgentRevision>().is_ok());
        assert!("ABC".parse::<AcpAgentRevision>().is_err());
    }

    #[test]
    fn validation_is_structural() {
        assert_eq!(validate_acp_agent_fields(&fields()), Ok(()));
        let invalid = |change: fn(&mut AcpAgentFields)| {
            let mut fields = fields();
            change(&mut fields);
            validate_acp_agent_fields(&fields).expect_err("invalid fields")
        };
        assert_eq!(
            invalid(|fields| fields.display_name = "  ".to_string()),
            AcpAgentValidationError::EmptyName
        );
        assert_eq!(
            invalid(|fields| fields.command.clear()),
            AcpAgentValidationError::EmptyCommand
        );
        assert_eq!(
            invalid(|fields| fields.command[0] = " ".to_string()),
            AcpAgentValidationError::EmptyCommand
        );
        assert!(matches!(
            invalid(|fields| {
                fields.env.insert("A=B".to_string(), "x".to_string());
            }),
            AcpAgentValidationError::InvalidEnvName { .. }
        ));
        assert_eq!(
            invalid(|fields| fields.reasoning_effort = Some(String::new())),
            AcpAgentValidationError::BlankValue {
                field: "reasoning_effort",
            }
        );
    }

    #[test]
    fn a_known_credential_belongs_in_a_slot_not_the_shared_env() {
        let mut fields = fields();
        assert_eq!(validate_acp_agent_credentials(&fields), Ok(()));
        fields
            .env
            .insert("ANTHROPIC_API_KEY".to_string(), "sk".to_string());
        let error = validate_acp_agent_credentials(&fields).expect_err("credential in env");
        assert!(error.to_string().contains("ANTHROPIC_API_KEY"), "{error}");
        assert!(!error.to_string().contains("sk"), "{error}");

        let mut fields = self::tests::fields();
        fields.credential_env = vec!["KEY".to_string()];
        assert!(
            validate_acp_agent_credentials(&fields).is_err(),
            "a slot may not also be in env"
        );
        fields.credential_env = vec!["TOKEN".to_string(), "TOKEN".to_string()];
        assert!(
            validate_acp_agent_credentials(&fields).is_err(),
            "duplicate slot"
        );
        fields.credential_env = vec!["TOKEN".to_string()];
        assert_eq!(validate_acp_agent_credentials(&fields), Ok(()));
    }

    #[test]
    fn taking_shared_credentials_moves_only_known_names_to_slots() {
        let mut env = BTreeMap::from([
            ("ANTHROPIC_API_KEY".to_string(), "sk".to_string()),
            ("OPENAI_API_KEY".to_string(), "sk-o".to_string()),
            ("REGION".to_string(), "eu".to_string()),
        ]);
        let mut slots = vec!["OPENAI_API_KEY".to_string()];
        let taken = take_shared_credentials(&mut env, &mut slots);
        assert_eq!(env.keys().collect::<Vec<_>>(), vec!["REGION"]);
        assert_eq!(slots, vec!["OPENAI_API_KEY", "ANTHROPIC_API_KEY"]);
        assert_eq!(
            taken.get("ANTHROPIC_API_KEY").map(String::as_str),
            Some("sk")
        );
        assert_eq!(taken.len(), 2);
        assert!(take_shared_credentials(&mut env, &mut slots).is_empty());
    }

    #[test]
    fn a_replace_keeps_preserved_values_takes_new_ones_and_drops_the_rest() {
        let stored = BTreeMap::from([
            ("KEEP".to_string(), "kept".to_string()),
            ("BOTH".to_string(), "old".to_string()),
            ("DROP".to_string(), "gone".to_string()),
        ]);
        let replace = AcpAgentReplace {
            display_name:      "Claude".to_string(),
            description:       None,
            command:           vec!["agent".to_string()],
            model:             None,
            reasoning_effort:  None,
            read_only_mode:    None,
            env:               BTreeMap::from([
                ("BOTH".to_string(), "new".to_string()),
                ("ADDED".to_string(), "added".to_string()),
            ]),
            preserve_env_keys: vec![
                "KEEP".to_string(),
                "BOTH".to_string(),
                "NEVER_STORED".to_string(),
            ],
            credential_env:    vec![],
            credentials:       AcpCredentialMode::PerUser,
        };
        assert_eq!(
            replace.into_fields(&stored).env,
            BTreeMap::from([
                ("ADDED".to_string(), "added".to_string()),
                ("BOTH".to_string(), "new".to_string()),
                ("KEEP".to_string(), "kept".to_string()),
            ])
        );
    }

    #[test]
    fn the_view_names_the_environment_without_its_values_and_the_entry_splits_the_command() {
        let definition = AcpAgentDefinition {
            id:       AcpAgentId::new("claude").unwrap(),
            revision: AcpAgentRevision::from_bytes(b"x"),
            fields:   fields(),
            detected: None,
        };
        let view = AcpAgentView::from(&definition);
        assert_eq!(view.env_keys, ["KEY"]);
        let json = serde_json::to_string(&view).unwrap();
        assert!(!json.contains("secret"), "{json}");
        let entry = definition.catalog_entry();
        assert_eq!(entry.config.command, "claude-agent-acp");
        assert_eq!(entry.config.args, ["--stdio"]);
        assert_eq!(entry.config.env["KEY"], "secret");
        assert_eq!(entry.model.as_deref(), Some("opus"));
    }
}
