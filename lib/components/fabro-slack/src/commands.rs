//! `@fabro` commands: a top-level mention of the bot in a channel, parsed into
//! what the person asked for. The server decides what each does in the
//! channel's project.

use fabro_types::Principal;
use serde_json::Value;

use crate::payload;

/// A mention of the bot that is not a reply in a thread.
#[derive(Debug, Clone, PartialEq)]
pub struct SlackCommand {
    pub channel: String,
    /// The mention's message timestamp: replies go in its thread.
    pub ts:      String,
    pub actor:   Principal,
    /// The text after the mention.
    pub text:    String,
}

impl SlackCommand {
    #[must_use]
    pub fn kind(&self) -> CommandKind {
        parse_command_text(&self.text)
    }
}

/// What a command asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandKind {
    Help,
    Status,
    Waiting,
    Projects,
    /// Link the sender's Slack user to their Fabro user, so the runs they
    /// start act for them. Answered to the sender alone.
    Link,
    /// Remove the sender's link.
    Unlink,
    /// Start `workflow` with `request`. `brief` and `explore` are shorthands
    /// for `run brief` and `run explore`.
    Run {
        workflow: String,
        request:  String,
    },
    /// Anything else, kept for the reply.
    Unknown(String),
}

/// Parse a top-level `app_mention` event into a command. Mentions in a
/// thread, messages from bots and edits are not commands.
pub fn parse_mention(payload: &Value) -> Option<SlackCommand> {
    let event = &payload["event"];
    if event["type"].as_str()? != "app_mention" {
        return None;
    }
    if event["bot_id"].is_string() || event["subtype"].is_string() {
        return None;
    }
    if event["thread_ts"].is_string() {
        return None;
    }
    let channel = event["channel"].as_str()?.to_string();
    let ts = event["ts"].as_str()?.to_string();
    let actor = payload::event_actor(payload)?;
    let text = strip_mentions(event["text"].as_str().unwrap_or_default());
    Some(SlackCommand {
        channel,
        ts,
        actor,
        text,
    })
}

/// The text with leading `<@U…>` mentions removed.
fn strip_mentions(text: &str) -> String {
    let mut rest = text.trim();
    while let Some(after) = rest.strip_prefix("<@") {
        match after.split_once('>') {
            Some((_, tail)) => rest = tail.trim_start(),
            None => break,
        }
    }
    rest.trim().to_string()
}

/// Parse the text after the mention.
#[must_use]
pub fn parse_command_text(text: &str) -> CommandKind {
    let text = text.trim();
    let (word, rest) = match text.split_once(char::is_whitespace) {
        Some((word, rest)) => (word, rest.trim()),
        None => (text, ""),
    };
    match word.to_ascii_lowercase().as_str() {
        "" | "help" => CommandKind::Help,
        "status" => CommandKind::Status,
        "waiting" => CommandKind::Waiting,
        "projects" => CommandKind::Projects,
        "link" => CommandKind::Link,
        "unlink" => CommandKind::Unlink,
        "brief" | "explore" => CommandKind::Run {
            workflow: word.to_ascii_lowercase(),
            request:  rest.to_string(),
        },
        "run" => {
            let (workflow, request) = match rest.split_once(char::is_whitespace) {
                Some((workflow, request)) => (workflow, request.trim()),
                None => (rest, ""),
            };
            if workflow.is_empty() {
                CommandKind::Unknown(text.to_string())
            } else {
                CommandKind::Run {
                    workflow: workflow.to_ascii_lowercase(),
                    request:  request.to_string(),
                }
            }
        }
        _ => CommandKind::Unknown(text.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn commands_are_parsed() {
        assert_eq!(parse_command_text(""), CommandKind::Help);
        assert_eq!(parse_command_text("help"), CommandKind::Help);
        assert_eq!(parse_command_text("Status"), CommandKind::Status);
        assert_eq!(parse_command_text("waiting"), CommandKind::Waiting);
        assert_eq!(parse_command_text("projects"), CommandKind::Projects);
        assert_eq!(parse_command_text("link"), CommandKind::Link);
        assert_eq!(parse_command_text("Unlink"), CommandKind::Unlink);
        assert_eq!(
            parse_command_text("brief why is login slow?"),
            CommandKind::Run {
                workflow: "brief".to_string(),
                request:  "why is login slow?".to_string(),
            }
        );
        assert_eq!(parse_command_text("explore"), CommandKind::Run {
            workflow: "explore".to_string(),
            request:  String::new(),
        });
        assert_eq!(
            parse_command_text("run Deploy staging now"),
            CommandKind::Run {
                workflow: "deploy".to_string(),
                request:  "staging now".to_string(),
            }
        );
        assert_eq!(
            parse_command_text("run"),
            CommandKind::Unknown("run".to_string())
        );
        assert_eq!(
            parse_command_text("dance"),
            CommandKind::Unknown("dance".to_string())
        );
    }

    fn mention(event: &Value) -> Value {
        json!({ "team_id": "T1", "event": event })
    }

    #[test]
    fn a_top_level_mention_is_a_command() {
        let command = parse_mention(&mention(&json!({
            "type": "app_mention",
            "channel": "C1",
            "ts": "100.1",
            "user": "U1",
            "text": "<@UBOT> brief  look at login"
        })))
        .unwrap();
        assert_eq!(command.channel, "C1");
        assert_eq!(command.ts, "100.1");
        assert_eq!(command.text, "brief  look at login");
        assert_eq!(command.kind(), CommandKind::Run {
            workflow: "brief".to_string(),
            request:  "look at login".to_string(),
        });
        assert!(matches!(command.actor, Principal::Slack { ref user_id, .. } if user_id == "U1"));
    }

    #[test]
    fn bots_threads_and_other_events_are_not_commands() {
        let base = json!({
            "type": "app_mention", "channel": "C1", "ts": "1.1", "user": "U1", "text": "<@UBOT> status"
        });
        let mut bot = base.clone();
        bot["bot_id"] = json!("B1");
        assert!(parse_mention(&mention(&bot)).is_none());
        let mut edited = base.clone();
        edited["subtype"] = json!("message_changed");
        assert!(parse_mention(&mention(&edited)).is_none());
        let mut threaded = base.clone();
        threaded["thread_ts"] = json!("0.5");
        assert!(parse_mention(&mention(&threaded)).is_none());
        let mut message = base;
        message["type"] = json!("message");
        assert!(parse_mention(&mention(&message)).is_none());
    }
}
