//! Releases of a project: the tracks its releases are on, the record of what
//! people decided about each one, what a release contains, and the SQLite
//! store behind them.
//!
//! GitHub is the fact and the record is the intent. A release's status is
//! derived ([`derive_status`]) from its run and its tag, and what it contains
//! is read from Git; neither is typed in by anyone.

mod access;
mod change;
mod error;
mod id;
mod release;
mod status;
mod store;
mod track;
mod version;

pub use access::{ReleaseAction, permits};
pub use change::{
    CommitMessage, RecordedChange, ReleaseChange, ReleaseChangeAuthor, ReleaseChangeList,
    ReleaseChangePullRequest, ReleaseChangeRun, UnreleasedChanges, describe_commit,
};
pub use error::{ReleaseStoreError, ReleaseValidationError};
pub use id::{ReleaseId, ReleaseRevision, ReleaseRevisionParseError, ReleaseTrackId};
pub use release::{
    Release, ReleaseCut, ReleaseDraft, ReleasePublication, ReleaseRecord, ReleaseReplace,
    ReleaseRun, ReleaseRunStage,
};
pub use status::{ReleaseFacts, ReleaseStatus, derive_status};
pub use store::{NewRelease, ReleaseStore, StoredChanges};
pub use track::{
    DEFAULT_RELEASE_WORKFLOW, DEFAULT_TRACK_ID, ReleaseTrack, ReleaseTrackReplace, TagOwner,
    UntrackedTag, classify_tag,
};
pub use version::{ReleaseVersion, ReleaseVersionScheme};
