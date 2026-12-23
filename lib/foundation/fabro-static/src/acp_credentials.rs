//! The environment variable names that carry an ACP agent's account
//! credential. An agent definition may not set them in its shared `env`;
//! each user stores their own value for the agent's credential slots.
//!
//! This is the one list. `apps/fabro-web/app/lib/credential-heuristics.ts`
//! guesses at form fields by pattern and entropy, and is not a copy of it.

use crate::EnvVars;

const ACP_CREDENTIAL_ENV_NAMES: &[&str] = &[
    "CLAUDE_CODE_OAUTH_TOKEN",
    EnvVars::ANTHROPIC_API_KEY,
    "ANTHROPIC_AUTH_TOKEN",
    EnvVars::OPENAI_API_KEY,
    "CODEX_API_KEY",
    EnvVars::GEMINI_API_KEY,
    EnvVars::GOOGLE_API_KEY,
    "ANTIGRAVITY_OAUTH_TOKEN",
];

/// Whether `name` is a known ACP account credential.
#[must_use]
pub fn is_acp_credential_env_name(name: &str) -> bool {
    ACP_CREDENTIAL_ENV_NAMES.contains(&name)
}

/// Every known ACP account credential name.
#[must_use]
pub fn acp_credential_env_names() -> &'static [&'static str] {
    ACP_CREDENTIAL_ENV_NAMES
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_list_names_each_vendor_credential() {
        for name in [
            "CLAUDE_CODE_OAUTH_TOKEN",
            "ANTHROPIC_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
        ] {
            assert!(is_acp_credential_env_name(name), "{name}");
        }
        assert!(!is_acp_credential_env_name("HOME"));
    }
}
