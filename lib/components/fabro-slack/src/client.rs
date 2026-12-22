use fabro_static::EnvVars;
use serde_json::{Value, json};
use tracing::debug;

const SLACK_API_BASE: &str = "https://slack.com/api";

/// The Slack Web API base: `SLACK_BASE_URL` when set, else Slack's.
#[expect(
    clippy::disallowed_methods,
    reason = "Slack client supports a documented process-env API base URL override."
)]
pub fn default_api_base() -> String {
    std::env::var(EnvVars::SLACK_BASE_URL).unwrap_or_else(|_| SLACK_API_BASE.to_string())
}

/// Who a bot token belongs to, as `auth.test` reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackAuth {
    pub team_id: String,
    pub team:    String,
    pub user_id: String,
}

/// A channel the bot is a member of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackChannel {
    pub id:         String,
    pub name:       String,
    pub is_private: bool,
}

/// The most channels read from `users.conversations`, across pages.
const MAX_CHANNELS: usize = 1000;

#[derive(Debug, Clone)]
pub struct PostedMessage {
    pub channel_id: String,
    pub ts:         String,
}

#[derive(Clone)]
pub struct SlackClient {
    bot_token: String,
    api_base:  String,
    http:      fabro_http::HttpClient,
}

impl SlackClient {
    pub fn new(bot_token: String) -> Self {
        let api_base = default_api_base();
        Self {
            bot_token,
            api_base,
            http: fabro_http::http_client().expect("Slack HTTP client should build"),
        }
    }

    pub fn with_api_base_and_http(
        bot_token: String,
        api_base: String,
        http: fabro_http::HttpClient,
    ) -> Self {
        Self {
            bot_token,
            api_base,
            http,
        }
    }

    pub fn http(&self) -> &fabro_http::HttpClient {
        &self.http
    }

    pub fn api_base(&self) -> &str {
        &self.api_base
    }

    /// Check the bot token: `auth.test`.
    pub async fn auth_test(&self) -> Result<SlackAuth, SlackApiError> {
        let resp = self
            .http
            .post(format!("{}/auth.test", self.api_base))
            .bearer_auth(&self.bot_token)
            .send()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;
        let json: Value = resp
            .json()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;
        parse_auth_test_response(&json)
    }

    /// The public and private channels the bot is a member of
    /// (`users.conversations`), by name.
    pub async fn member_channels(&self) -> Result<Vec<SlackChannel>, SlackApiError> {
        let mut channels = Vec::new();
        let mut cursor = String::new();
        loop {
            let resp = self
                .http
                .get(format!("{}/users.conversations", self.api_base))
                .bearer_auth(&self.bot_token)
                .query(&[
                    ("types", "public_channel,private_channel"),
                    ("exclude_archived", "true"),
                    ("limit", "200"),
                    ("cursor", cursor.as_str()),
                ])
                .send()
                .await
                .map_err(|e| SlackApiError::Http(e.to_string()))?;
            let json: Value = resp
                .json()
                .await
                .map_err(|e| SlackApiError::Http(e.to_string()))?;
            let (page, next) = parse_conversations_response(&json)?;
            channels.extend(page);
            match next {
                Some(next) if channels.len() < MAX_CHANNELS => cursor = next,
                _ => break,
            }
        }
        channels.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(channels)
    }

    pub async fn post_message(
        &self,
        channel: &str,
        blocks: &[Value],
        thread_ts: Option<&str>,
    ) -> Result<PostedMessage, SlackApiError> {
        let body = build_post_message_body(channel, blocks, thread_ts);
        let resp = self
            .http
            .post(format!("{}/chat.postMessage", self.api_base))
            .bearer_auth(&self.bot_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;

        let json: Value = resp
            .json()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;

        let posted = parse_post_message_response(&json)?;
        debug!(channel, ts = %posted.ts, "Posted Slack message");
        Ok(posted)
    }

    /// Post a message only `user` can see in `channel` (`chat.postEphemeral`,
    /// which the `chat:write` scope covers), in the thread under `thread_ts`.
    pub async fn post_ephemeral(
        &self,
        channel: &str,
        user: &str,
        blocks: &[Value],
        thread_ts: Option<&str>,
    ) -> Result<(), SlackApiError> {
        let mut body = build_post_message_body(channel, blocks, thread_ts);
        body["user"] = json!(user);
        let resp = self
            .http
            .post(format!("{}/chat.postEphemeral", self.api_base))
            .bearer_auth(&self.bot_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;
        let json: Value = resp
            .json()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;
        check_ok(&json)?;
        debug!(channel, "Posted an ephemeral Slack message");
        Ok(())
    }

    pub async fn update_message(
        &self,
        channel: &str,
        ts: &str,
        blocks: &[Value],
    ) -> Result<(), SlackApiError> {
        let body = build_update_message_body(channel, ts, blocks);
        let resp = self
            .http
            .post(format!("{}/chat.update", self.api_base))
            .bearer_auth(&self.bot_token)
            .json(&body)
            .send()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;

        let json: Value = resp
            .json()
            .await
            .map_err(|e| SlackApiError::Http(e.to_string()))?;

        check_ok(&json)?;
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SlackApiError {
    #[error("Slack HTTP error: {0}")]
    Http(String),
    #[error("Slack API error: {0}")]
    Api(String),
}

fn check_ok(response: &Value) -> Result<(), SlackApiError> {
    if response["ok"].as_bool() != Some(true) {
        let error = response["error"].as_str().unwrap_or("unknown_error");
        return Err(SlackApiError::Api(error.to_string()));
    }
    Ok(())
}

pub fn parse_post_message_response(response: &Value) -> Result<PostedMessage, SlackApiError> {
    check_ok(response)?;
    let channel_id = response["channel"]
        .as_str()
        .ok_or_else(|| SlackApiError::Api("missing channel in response".to_string()))?;
    let ts = response["ts"]
        .as_str()
        .ok_or_else(|| SlackApiError::Api("missing ts in response".to_string()))?;
    Ok(PostedMessage {
        channel_id: channel_id.to_string(),
        ts:         ts.to_string(),
    })
}

pub fn parse_auth_test_response(response: &Value) -> Result<SlackAuth, SlackApiError> {
    check_ok(response)?;
    let field = |name: &str| response[name].as_str().unwrap_or_default().to_string();
    Ok(SlackAuth {
        team_id: field("team_id"),
        team:    field("team"),
        user_id: field("user_id"),
    })
}

/// One page of `users.conversations`, and the cursor of the next.
pub fn parse_conversations_response(
    response: &Value,
) -> Result<(Vec<SlackChannel>, Option<String>), SlackApiError> {
    check_ok(response)?;
    let channels = response["channels"]
        .as_array()
        .map(|channels| {
            channels
                .iter()
                .filter_map(|channel| {
                    Some(SlackChannel {
                        id:         channel["id"].as_str()?.to_string(),
                        name:       channel["name"].as_str().unwrap_or_default().to_string(),
                        is_private: channel["is_private"].as_bool().unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let next = response["response_metadata"]["next_cursor"]
        .as_str()
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_string);
    Ok((channels, next))
}

pub fn parse_wss_url(response: &Value) -> Result<String, SlackApiError> {
    check_ok(response)?;
    response["url"]
        .as_str()
        .map(std::string::ToString::to_string)
        .ok_or_else(|| SlackApiError::Api("missing url in response".to_string()))
}

fn build_post_message_body(channel: &str, blocks: &[Value], thread_ts: Option<&str>) -> Value {
    let mut body = json!({
        "channel": channel,
        "blocks": blocks
    });
    if let Some(ts) = thread_ts {
        body["thread_ts"] = json!(ts);
    }
    body
}

fn build_update_message_body(channel: &str, ts: &str, blocks: &[Value]) -> Value {
    json!({
        "channel": channel,
        "ts": ts,
        "blocks": blocks
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn post_message_request_body_format() {
        let body =
            build_post_message_body("#general", &[serde_json::json!({"type": "section"})], None);
        assert_eq!(body["channel"], "#general");
        assert_eq!(body["blocks"][0]["type"], "section");
        assert!(body["thread_ts"].is_null());
    }

    #[test]
    fn post_message_request_body_with_thread() {
        let body = build_post_message_body(
            "#general",
            &[serde_json::json!({"type": "section"})],
            Some("1234.5678"),
        );
        assert_eq!(body["thread_ts"], "1234.5678");
    }

    #[test]
    fn update_message_request_body_format() {
        let body = build_update_message_body("#general", "1234.5678", &[
            serde_json::json!({"type": "section"}),
        ]);
        assert_eq!(body["channel"], "#general");
        assert_eq!(body["ts"], "1234.5678");
        assert_eq!(body["blocks"][0]["type"], "section");
    }

    #[test]
    fn parse_post_message_response_extracts_channel_and_ts() {
        let response = serde_json::json!({
            "ok": true,
            "channel": "C1234567890",
            "ts": "1234.5678"
        });
        let posted = parse_post_message_response(&response).unwrap();
        assert_eq!(posted.channel_id, "C1234567890");
        assert_eq!(posted.ts, "1234.5678");
    }

    #[test]
    fn parse_post_message_response_api_error() {
        let response = serde_json::json!({
            "ok": false,
            "error": "not_in_channel"
        });
        let err = parse_post_message_response(&response).unwrap_err();
        assert!(err.to_string().contains("not_in_channel"));
    }

    #[test]
    fn parse_wss_url_success() {
        let response = serde_json::json!({
            "ok": true,
            "url": "wss://wss-primary.slack.com/link/?ticket=abc123"
        });
        let url = parse_wss_url(&response).unwrap();
        assert!(url.starts_with("wss://"));
        assert!(url.contains("ticket=abc123"));
    }

    #[test]
    fn parse_wss_url_api_error() {
        let response = serde_json::json!({
            "ok": false,
            "error": "invalid_auth"
        });
        let err = parse_wss_url(&response).unwrap_err();
        assert!(err.to_string().contains("invalid_auth"));
    }

    #[test]
    fn parse_wss_url_missing_url() {
        let response = serde_json::json!({
            "ok": true
        });
        let err = parse_wss_url(&response).unwrap_err();
        assert!(err.to_string().contains("missing url"));
    }

    #[test]
    fn parse_auth_test_reads_the_team_and_user() {
        let response = serde_json::json!({
            "ok": true, "team_id": "T1", "team": "Acme", "user_id": "U9"
        });
        let auth = parse_auth_test_response(&response).unwrap();
        assert_eq!(auth.team, "Acme");
        assert_eq!(auth.user_id, "U9");
        let err = parse_auth_test_response(&serde_json::json!({
            "ok": false, "error": "invalid_auth"
        }))
        .unwrap_err();
        assert!(err.to_string().contains("invalid_auth"));
    }

    #[test]
    fn parse_conversations_reads_channels_and_the_next_cursor() {
        let response = serde_json::json!({
            "ok": true,
            "channels": [
                { "id": "C1", "name": "eng", "is_private": false },
                { "id": "G2", "name": "ops", "is_private": true }
            ],
            "response_metadata": { "next_cursor": "dXNlcjpVMDYxTkZUVDI=" }
        });
        let (channels, next) = parse_conversations_response(&response).unwrap();
        assert_eq!(channels.len(), 2);
        assert!(channels[1].is_private);
        assert_eq!(next.as_deref(), Some("dXNlcjpVMDYxTkZUVDI="));

        let last = serde_json::json!({
            "ok": true, "channels": [], "response_metadata": { "next_cursor": "" }
        });
        assert_eq!(parse_conversations_response(&last).unwrap().1, None);
    }

    #[test]
    fn slack_api_error_display() {
        let http_err = SlackApiError::Http("timeout".to_string());
        assert_eq!(http_err.to_string(), "Slack HTTP error: timeout");

        let api_err = SlackApiError::Api("channel_not_found".to_string());
        assert_eq!(api_err.to_string(), "Slack API error: channel_not_found");
    }
}
