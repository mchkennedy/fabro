//! Masking the values a session must never report: the tokens its MCP
//! servers carry.
//!
//! A session hands its agent tokens (in an MCP server's headers or env), and
//! an agent can print one: in its stderr, in a line that is not JSON-RPC, in
//! its answer or a tool call's output. Everything the session reports (its
//! events, its errors and its debug logs) passes through a [`Masker`] that
//! replaces each sensitive value with [`MASK`]. An answer streams in chunks
//! that can split a value, so a [`StreamMask`] holds back the end of the
//! text while it could still be the start of one.

use std::fmt;
use std::sync::Arc;

use serde_json::Value;

/// What a masked value becomes.
pub const MASK: &str = "REDACTED";

/// The shortest value masked: a shorter one would mask ordinary text.
const MIN_LEN: usize = 8;

/// Replaces the session's sensitive values. Its `Debug` counts them only.
#[derive(Clone, Default)]
pub(crate) struct Masker {
    /// Longest first, so a value that contains another is masked whole.
    values: Arc<[String]>,
}

impl fmt::Debug for Masker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Masker")
            .field("values", &self.values.len())
            .finish()
    }
}

impl Masker {
    pub(crate) fn new(values: impl IntoIterator<Item = String>) -> Self {
        let mut values: Vec<String> = values
            .into_iter()
            .filter(|value| value.len() >= MIN_LEN)
            .collect();
        values.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        values.dedup();
        Self {
            values: values.into(),
        }
    }

    /// This masker and `more`.
    pub(crate) fn with(&self, more: impl IntoIterator<Item = String>) -> Self {
        Self::new(self.values.iter().cloned().chain(more))
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub(crate) fn mask(&self, text: &str) -> String {
        let mut text = text.to_owned();
        for value in self.values.iter() {
            if text.contains(value.as_str()) {
                text = text.replace(value.as_str(), MASK);
            }
        }
        text
    }

    /// Every string in `value`, masked.
    pub(crate) fn mask_value(&self, value: &Value) -> Value {
        if self.is_empty() {
            return value.clone();
        }
        match value {
            Value::String(text) => Value::String(self.mask(text)),
            Value::Array(items) => Value::Array(items.iter().map(|v| self.mask_value(v)).collect()),
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(key, v)| (self.mask(key), self.mask_value(v)))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Where the longest suffix of `text` that begins some value (but is not
    /// all of it) starts; `text.len()` when none does.
    fn held_from(&self, text: &str) -> usize {
        let mut from = text.len();
        for value in self.values.iter() {
            let longest = value.len().saturating_sub(1).min(text.len());
            for len in (1..=longest).rev() {
                let start = text.len() - len;
                if start >= from {
                    break;
                }
                if text.is_char_boundary(start) && value.starts_with(&text[start..]) {
                    from = start;
                    break;
                }
            }
        }
        from
    }
}

/// Masks text that arrives in chunks: what it releases never ends in the
/// first part of a value whose rest is still to come.
#[derive(Debug, Default)]
pub(crate) struct StreamMask {
    held: String,
}

impl StreamMask {
    /// Take `chunk`; the masked text that can be released now.
    pub(crate) fn push(&mut self, masker: &Masker, chunk: &str) -> String {
        if masker.is_empty() {
            return chunk.to_owned();
        }
        self.held.push_str(chunk);
        let masked = masker.mask(&self.held);
        let from = masker.held_from(&masked);
        let released = masked[..from].to_owned();
        masked[from..].clone_into(&mut self.held);
        released
    }

    /// Release what is held: the stream ended.
    pub(crate) fn finish(&mut self, masker: &Masker) -> String {
        masker.mask(&std::mem::take(&mut self.held))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const TOKEN: &str = "eyJhbGciOi.secret-token-value";

    #[test]
    fn values_are_masked_in_text_and_json_and_short_ones_ignored() {
        let masker = Masker::new([TOKEN.to_owned(), "short".to_owned()]);
        assert_eq!(
            masker.mask(&format!("Authorization: Bearer {TOKEN}; short")),
            "Authorization: Bearer REDACTED; short"
        );
        assert_eq!(
            masker.mask_value(&json!({ "env": [{ "value": TOKEN }], "n": 1 })),
            json!({ "env": [{ "value": "REDACTED" }], "n": 1 })
        );
        assert!(!format!("{masker:?}").contains(TOKEN));
    }

    #[test]
    fn a_value_split_across_chunks_is_masked_whole() {
        let masker = Masker::new([TOKEN.to_owned()]);
        let mut stream = StreamMask::default();
        let text = format!("token is {TOKEN} and more");
        let mut released = String::new();
        for chunk in text.as_bytes().chunks(3) {
            released.push_str(&stream.push(&masker, std::str::from_utf8(chunk).unwrap()));
            assert!(!released.contains("secret-token"), "{released}");
        }
        released.push_str(&stream.finish(&masker));
        assert_eq!(released, "token is REDACTED and more");
    }

    #[test]
    fn a_stream_with_nothing_to_mask_releases_at_once() {
        let mut stream = StreamMask::default();
        assert_eq!(stream.push(&Masker::default(), "eyJ"), "eyJ");
        let masker = Masker::new([TOKEN.to_owned()]);
        assert_eq!(stream.push(&masker, "plain "), "plain ");
        assert_eq!(stream.push(&masker, "ends eyJ"), "ends ");
        assert_eq!(stream.push(&masker, "son"), "eyJson");
        assert_eq!(stream.finish(&masker), "");
    }
}
