use serde::{Deserialize, Serialize};
use strum::{Display, EnumString, IntoStaticStr, VariantArray, VariantNames};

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
    VariantArray,
    VariantNames,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum AgentBackend {
    #[default]
    Api,
    Acp,
}

impl AgentBackend {
    /// Whether this is the API backend, the default a record leaves out.
    #[must_use]
    pub fn is_api(&self) -> bool {
        *self == Self::Api
    }

    #[must_use]
    pub fn expected_values() -> String {
        <Self as VariantNames>::VARIANTS.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::AgentBackend;

    #[test]
    fn agent_backend_accepts_only_api_and_acp() {
        assert_eq!("api".parse::<AgentBackend>().unwrap(), AgentBackend::Api);
        assert_eq!("acp".parse::<AgentBackend>().unwrap(), AgentBackend::Acp);
        assert!("cli".parse::<AgentBackend>().is_err());
        assert_eq!(AgentBackend::expected_values(), "api, acp");
    }
}
