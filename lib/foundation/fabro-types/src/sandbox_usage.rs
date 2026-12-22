//! What a run's sandbox used, as its provider bills it.

use chrono::{DateTime, Utc};
use lithos_llm::types::Cost;
use serde::{Deserialize, Serialize};

use crate::SandboxProviderKind;

/// One sandbox's machine time and cost, provider-neutral. Fabro keeps its
/// own copy of each, since a provider may stop answering for a deleted
/// sandbox (Boat after 30 days).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxUsage {
    pub provider:          SandboxProviderKind,
    pub sandbox_id:        String,
    /// The provider's size name, when it has sizes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size:              Option<String>,
    /// Billable seconds as the provider bills them: on Boat, machine time
    /// with the size's multiplier applied.
    pub billed_seconds:    u64,
    /// Wall-clock machine time, when the provider's multiplier is known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine_seconds:   Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost:              Option<Cost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_cpu:          Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_memory_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oom_kills:         Option<u32>,
    /// The sandbox was up when the usage was read.
    pub running:           bool,
    pub captured_at:       DateTime<Utc>,
}
