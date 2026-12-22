//! The model and usage facts the records carry, as the view names them.

use fabro_types::{ModelRef, StageProjection};
use lithos_llm::catalog::{ModelId, ProviderId};
use lithos_llm::types::Usage;
use serde_json::Value;

pub(super) fn usage_of(value: Option<&Value>) -> Option<Usage> {
    serde_json::from_value(value?.clone()).ok()
}

/// `provider/model` into its parts, or the model alone.
pub(super) fn split_model(model: &str) -> (Option<&str>, &str) {
    match model.split_once('/') {
        Some((provider, model)) if !provider.is_empty() && !model.is_empty() => {
            (Some(provider), model)
        }
        _ => (None, model),
    }
}

pub(super) fn model_ref(provider: Option<&str>, model: &str) -> Option<ModelRef> {
    let provider = provider.filter(|provider| !provider.is_empty())?;
    Some(ModelRef::new(
        ProviderId::new(provider),
        ModelId::new(model),
    ))
}

/// A name an ACP agent gives for what it runs on, when it is one: not
/// blank, and not the agent's `default` alias.
pub(super) fn acp_model_name(model: &str) -> Option<&str> {
    let model = model.trim();
    (!model.is_empty() && !model.eq_ignore_ascii_case("default")).then_some(model)
}

/// Names an ACP stage's `model` (`acp:<name>`), the identity its usage is
/// grouped under. `replace` is for a name more specific than any before it
/// (a selection, a report); otherwise the name only fills an empty model. A
/// blank name or the `default` alias changes nothing.
pub(super) fn set_acp_stage_model(stage: &mut StageProjection, name: Option<&str>, replace: bool) {
    let Some(name) = name.and_then(acp_model_name) else {
        return;
    };
    if replace || stage.model.is_none() {
        stage.model = Some(ModelRef::acp(name));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_selector_splits_into_provider_and_model() {
        assert_eq!(split_model("openai/gpt-5.4"), (Some("openai"), "gpt-5.4"));
        assert_eq!(split_model("gpt-5.4"), (None, "gpt-5.4"));
        assert!(model_ref(None, "gpt-5.4").is_none());
        assert!(model_ref(Some("openai"), "gpt-5.4").is_some());
    }
}
