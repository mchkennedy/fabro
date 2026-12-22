use fabro_api::types::{RunModelDefault, RunModelDefaultSource, UpdateRunModelDefaultRequest};
use serde_json::json;

#[test]
fn run_model_default_round_trips_every_source() {
    let web = json!({
        "provider": "anthropic",
        "model": "claude-sonnet-5.5",
        "configured": "anthropic/claude-sonnet-5.5",
        "source": "web",
        "ready": true,
        "in_use": { "provider": "anthropic", "model": "claude-sonnet-5.5" }
    });
    let api: RunModelDefault = serde_json::from_value(web.clone()).unwrap();
    assert_eq!(api.source, RunModelDefaultSource::Web);
    assert_eq!(serde_json::to_value(api).unwrap(), web);

    let unresolved = json!({
        "provider": null,
        "model": null,
        "configured": "gtp-5.4",
        "source": "settings_file",
        "ready": false,
        "in_use": null
    });
    let api: RunModelDefault = serde_json::from_value(unresolved.clone()).unwrap();
    assert_eq!(api.source, RunModelDefaultSource::SettingsFile);
    assert_eq!(serde_json::to_value(api).unwrap(), unresolved);

    let automatic: RunModelDefault = serde_json::from_value(json!({
        "provider": "openai",
        "model": "gpt-5.4",
        "configured": null,
        "source": "automatic",
        "ready": true,
        "in_use": { "provider": "openai", "model": "gpt-5.4" }
    }))
    .unwrap();
    assert_eq!(automatic.source, RunModelDefaultSource::Automatic);
    assert!(
        serde_json::from_value::<RunModelDefault>(json!({
            "provider": null, "model": null, "configured": null,
            "source": "elsewhere", "ready": false, "in_use": null
        }))
        .is_err()
    );
}

#[test]
fn the_update_request_names_a_provider_and_a_model() {
    let update: UpdateRunModelDefaultRequest =
        serde_json::from_value(json!({ "provider": "anthropic", "model": "sonnet" })).unwrap();
    assert_eq!(update.provider, "anthropic");
    assert_eq!(update.model, "sonnet");
    assert!(
        serde_json::from_value::<UpdateRunModelDefaultRequest>(json!({ "model": "sonnet" }))
            .is_err()
    );
}
