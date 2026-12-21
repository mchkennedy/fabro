//! Planned items, and where they come from.
//!
//! A release is always Fabro's own record. The items planned into it belong
//! to a [`PlanningProvider`]: Fabro's own table by default, an issue tracker
//! for a team that has one. The provider owns an item's title, slug, link and
//! the release it is in. Fabro owns the runs of an item, how far it has got
//! ([`PlannedItemState`], derived and never asked for) and what happens to it
//! at a cut.

mod fabro;
mod view;

use std::error::Error;
use std::fmt;
use std::str::FromStr;

use async_trait::async_trait;
pub use fabro::FabroPlanningProvider;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
pub use view::{
    ItemRunFacts, PlannedItemDetail, PlannedItemPullRequest, PlannedItemRun, PlannedItemRunLink,
    PlannedItemShipment, PlannedItemState, PullRequestState, ReconciledItem, ReleaseCarryOver,
    ReleasePlan, ReleaseReconciliation, derive_item_state, is_shaping_workflow,
};

use crate::{ReleaseId, ReleaseStoreError};

const MAX_KEY_CHARS: usize = 255;

/// Where a project's planned items come from. One value serves one project.
#[async_trait]
pub trait PlanningProvider: Send + Sync {
    fn capabilities(&self) -> PlanningCapabilities;

    /// The items `query` asks for, by release and then by position.
    async fn list_items(&self, query: &PlannedItemQuery)
    -> Result<Vec<PlannedItem>, PlanningError>;

    async fn get_item(&self, key: &PlannedItemKey) -> Result<Option<PlannedItem>, PlanningError>;

    async fn create_item(&self, draft: PlannedItemDraft) -> Result<PlannedItem, PlanningError>;

    async fn update_item(
        &self,
        key: &PlannedItemKey,
        change: PlannedItemChange,
    ) -> Result<PlannedItem, PlanningError>;

    async fn delete_item(&self, key: &PlannedItemKey) -> Result<(), PlanningError>;

    /// Tell the provider what Fabro observed about an item. The Fabro
    /// provider does nothing; a tracker may move the issue or comment on it.
    async fn report_progress(
        &self,
        key: &PlannedItemKey,
        progress: &PlannedItemProgress,
    ) -> Result<(), PlanningError>;
}

/// What a provider lets Fabro do. A method whose capability is missing
/// answers [`PlanningError::Unsupported`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "each is one independent yes or no on the wire"
)]
pub struct PlanningCapabilities {
    pub create:  bool,
    /// Change a title, a slug or a linked issue.
    pub edit:    bool,
    /// Put an item in a release, or take it out.
    pub assign:  bool,
    pub reorder: bool,
    pub delete:  bool,
}

/// Something a provider may not support, named as its capability is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, strum::Display, strum::IntoStaticStr)]
#[strum(serialize_all = "snake_case")]
pub enum PlanningOperation {
    Create,
    Edit,
    Assign,
    Reorder,
    Delete,
}

/// An item's key: opaque, and unique within its provider. Nothing but the
/// provider reads anything from it.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlannedItemKey(String);

impl PlannedItemKey {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for PlannedItemKey {
    type Err = PlanningError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.is_empty()
            || value.chars().count() > MAX_KEY_CHARS
            || value.chars().any(char::is_control)
        {
            return Err(PlanningError::Invalid {
                message: format!("a planned item's key has 1 to {MAX_KEY_CHARS} characters"),
            });
        }
        Ok(Self(value.to_string()))
    }
}

impl fmt::Display for PlannedItemKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl Serialize for PlannedItemKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for PlannedItemKey {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(D::Error::custom)
    }
}

/// One piece of work intended for a release, as every provider returns it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedItem {
    pub key:      PlannedItemKey,
    pub title:    String,
    /// What `deliver` takes and `docs/specs/<slug>.md` is named for. A
    /// tracker has none.
    pub slug:     Option<String>,
    /// Where the item is discussed, when that is not in Fabro.
    pub url:      Option<String>,
    /// The release it is in; `None` for an unscheduled one.
    pub release:  Option<ReleaseId>,
    /// Its place among the items of its release, from 0.
    pub position: u32,
}

/// Which items to list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum PlannedItemQuery {
    #[default]
    All,
    /// The items in no release.
    Unscheduled,
    /// The items in any of these releases.
    Releases(Vec<ReleaseId>),
}

/// The body of an item create.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemDraft {
    pub title:        String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slug:         Option<String>,
    /// The GitHub issue the item is about, in the project's repository.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issue_number: Option<u32>,
    #[serde(
        default,
        rename = "release_id",
        skip_serializing_if = "Option::is_none"
    )]
    pub release:      Option<ReleaseId>,
    /// Defaults to the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position:     Option<u32>,
}

/// The body of an item update. A field that is left out stays as it is, and
/// a null one is cleared.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannedItemChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title:        Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub slug:         Option<Option<String>>,
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub issue_number: Option<Option<u32>>,
    /// Null takes the item out of its release.
    #[serde(
        default,
        rename = "release_id",
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub release:      Option<Option<ReleaseId>>,
    /// Its place in its release. An item that changes release goes to the end
    /// without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position:     Option<u32>,
}

impl PlannedItemChange {
    /// What the change needs of a provider.
    #[must_use]
    pub fn operations(&self) -> Vec<PlanningOperation> {
        let edits = self.title.is_some() || self.slug.is_some() || self.issue_number.is_some();
        [
            (edits, PlanningOperation::Edit),
            (self.release.is_some(), PlanningOperation::Assign),
            (self.position.is_some(), PlanningOperation::Reorder),
        ]
        .into_iter()
        .filter_map(|(needed, operation)| needed.then_some(operation))
        .collect()
    }
}

/// What Fabro observed about an item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlannedItemProgress {
    /// Its pull requests merged.
    Merged,
    /// It is in a published release.
    Released { version: String, tag: String },
}

#[derive(Debug, thiserror::Error)]
pub enum PlanningError {
    #[error("the planning provider does not support this ({operation})")]
    Unsupported { operation: PlanningOperation },
    #[error("planned item not found: {key}")]
    NotFound { key: PlannedItemKey },
    #[error("release not found: {id}")]
    ReleaseNotFound { id: ReleaseId },
    #[error("another planned item has the slug {slug}")]
    SlugTaken { slug: String },
    #[error("{message}")]
    Invalid { message: String },
    /// The provider could not be asked: it is down, slow or rate-limited.
    #[error("the planning provider could not be reached")]
    Unavailable {
        #[source]
        source: Box<dyn Error + Send + Sync>,
    },
    /// Fabro's own store failed.
    #[error("the planned items could not be read or written")]
    Store {
        #[from]
        source: ReleaseStoreError,
    },
}

impl From<sqlx::Error> for PlanningError {
    fn from(source: sqlx::Error) -> Self {
        ReleaseStoreError::from(source).into()
    }
}
