//! The Slack app manifest Fabro needs: Socket Mode and interactivity on, the
//! bot scopes for posting, mentions, channel history and the channel picker,
//! and the bot events Fabro handles. Pasted into Slack's "Create an app from
//! a manifest", or opened through [`create_app_url`].

use serde_json::{Value, json};
use url::form_urlencoded;

/// The bot token scopes Fabro needs.
pub const BOT_SCOPES: &[&str] = &[
    "chat:write",
    "app_mentions:read",
    "channels:history",
    "groups:history",
    "channels:read",
    "groups:read",
];

/// The bot events Fabro subscribes to.
pub const BOT_EVENTS: &[&str] = &["app_mention", "message.channels", "message.groups"];

/// The manifest for an app named `app_name`.
#[must_use]
pub fn app_manifest(app_name: &str) -> Value {
    json!({
        "display_information": {
            "name": app_name,
            "description": "Start Fabro workflows and answer their questions from Slack.",
        },
        "features": {
            "bot_user": {
                "display_name": app_name,
                "always_online": true,
            },
        },
        "oauth_config": {
            "scopes": {
                "bot": BOT_SCOPES,
            },
        },
        "settings": {
            "event_subscriptions": {
                "bot_events": BOT_EVENTS,
            },
            "interactivity": {
                "is_enabled": true,
            },
            "org_deploy_enabled": false,
            "socket_mode_enabled": true,
            "token_rotation_enabled": false,
        },
    })
}

/// Slack's "create an app from this manifest" link. JSON is valid YAML, so
/// the manifest goes in the `manifest_yaml` parameter as JSON.
#[must_use]
pub fn create_app_url(manifest: &Value) -> String {
    let query = form_urlencoded::Serializer::new(String::new())
        .append_pair("new_app", "1")
        .append_pair("manifest_yaml", &manifest.to_string())
        .finish();
    format!("https://api.slack.com/apps?{query}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_manifest_turns_on_socket_mode_with_the_scopes_and_events_fabro_needs() {
        let manifest = app_manifest("Fabro");
        assert_eq!(manifest["settings"]["socket_mode_enabled"], true);
        assert_eq!(manifest["settings"]["interactivity"]["is_enabled"], true);
        let scopes = manifest["oauth_config"]["scopes"]["bot"]
            .as_array()
            .unwrap();
        assert!(scopes.iter().any(|scope| scope == "app_mentions:read"));
        assert_eq!(scopes.len(), BOT_SCOPES.len());
        let events = manifest["settings"]["event_subscriptions"]["bot_events"]
            .as_array()
            .unwrap();
        assert!(events.iter().any(|event| event == "message.groups"));
    }

    #[test]
    fn the_create_link_carries_the_encoded_manifest() {
        let manifest = app_manifest("Fabro");
        let link = create_app_url(&manifest);
        assert!(link.starts_with("https://api.slack.com/apps?new_app=1&manifest_yaml="));
        let query = link.split_once('?').unwrap().1;
        let (_, encoded) = form_urlencoded::parse(query.as_bytes())
            .find(|(key, _)| key == "manifest_yaml")
            .unwrap();
        let decoded: Value = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, manifest);
    }
}
