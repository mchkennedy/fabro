//! Promotion: cutting a release of one track from a published release of
//! another.
//!
//! A track with `promotes_from` takes its releases from the published ones of
//! that track, its candidates, and not from the head of the branch. A promoted
//! release has its candidate's commit and base version. Everything else is a
//! cut like any other: the run verifies the commit in full and asks again.

use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use fabro_project::Project;
use fabro_release::{
    NewRelease, Release, ReleaseId, ReleaseRecord, ReleaseReference, ReleaseTrack, ReleaseTrackId,
    ReleaseVersion,
};
use fabro_types::Principal;

use super::{
    Board, CutRequest, CutSource, collect, find_track, hold, invalid_version, release_cancelled,
    release_not_found, require_no_active_run, tag_exists_error,
};
use crate::server::{ApiError, AppState, StatusCode};

/// How a release is promoted.
pub(in crate::server) struct PromoteRequest {
    /// The track to promote to, when several promote from the release's.
    pub(in crate::server) track:    Option<String>,
    pub(in crate::server) base_tag: Option<String>,
    pub(in crate::server) trigger:  &'static str,
}

/// The release a promotion cuts.
struct Target {
    version: String,
    /// The one that is planned already.
    record:  Option<ReleaseRecord>,
}

pub(super) fn release_not_published(tag: &str) -> ApiError {
    ApiError::with_code(
        StatusCode::CONFLICT,
        format!("release {tag} is not published"),
        "release_not_published",
    )
}

fn not_promotable(detail: String) -> ApiError {
    ApiError::with_code(
        StatusCode::UNPROCESSABLE_ENTITY,
        detail,
        "release_not_promotable",
    )
}

impl Board<'_> {
    /// The published release `reference` names, by id or by tag, with its
    /// track and its version.
    pub(super) fn published(
        &self,
        reference: &str,
    ) -> Result<(ReleaseReference, &ReleaseTrack, ReleaseVersion), ApiError> {
        let tag = match self.record(reference) {
            Some(record) => self.tag_of(record)?,
            None => reference.to_string(),
        };
        let Some(release) = self.reference(&tag) else {
            return Err(if self.record(reference).is_some() {
                release_not_published(&tag)
            } else {
                release_not_found(reference)
            });
        };
        let track = find_track(&self.tracks, Some(release.track_id.as_str()))?;
        let version = track
            .parse_version(&release.version)
            .map_err(|err| invalid_version(&err))?;
        Ok((release, track, version))
    }

    /// What promoting `candidate` to `track` cuts, or why it cannot be.
    fn promotion_target(
        &self,
        track: &ReleaseTrack,
        candidate: &ReleaseVersion,
    ) -> Result<Target, ApiError> {
        let on_track = self
            .records
            .iter()
            .filter(|record| record.track_id == track.id)
            .filter_map(|record| Some((track.parse_version(&record.version).ok()?, record)))
            .collect::<Vec<_>>();
        if track.suffix.is_some() {
            // The next prerelease: the one that is planned, or a new number.
            let planned = on_track
                .iter()
                .filter(|(version, record)| {
                    version.same_base(candidate) && self.is_open(&record.id)
                })
                .filter(|(_, record)| require_no_active_run(record, self.run_of(record)).is_ok())
                .min_by(|(a, _), (b, _)| a.cmp(b));
            if let Some((_, record)) = planned {
                return Ok(Target {
                    version: record.version.clone(),
                    record:  Some((*record).clone()),
                });
            }
            let tagged = self.tags_of(track);
            let used = on_track
                .iter()
                .map(|(version, _)| version)
                .chain(tagged.iter().map(|tag| &tag.version));
            let version = track
                .promoted_version(candidate, used)
                .map_err(|err| invalid_version(&err))?;
            return Ok(Target {
                version: version.to_string(),
                record:  None,
            });
        }
        let version = track
            .promoted_version(candidate, [])
            .map_err(|err| invalid_version(&err))?;
        if let Some(out) = self
            .tags_of(track)
            .into_iter()
            .find(|tag| tag.version.same_base(&version))
        {
            return Err(tag_exists_error(&out.tag));
        }
        let Some((_, record)) = on_track.iter().find(|(known, _)| known.same_base(&version)) else {
            return Ok(Target {
                version: version.to_string(),
                record:  None,
            });
        };
        if record.cancelled_at.is_some() {
            return Err(release_cancelled(record));
        }
        require_no_active_run(record, self.run_of(record))?;
        Ok(Target {
            version: record.version.clone(),
            record:  Some((*record).clone()),
        })
    }

    /// The tracks that take their releases from `track`.
    fn promoting_from<'b>(
        &'b self,
        track: &'b ReleaseTrack,
    ) -> impl Iterator<Item = &'b ReleaseTrack> {
        self.tracks
            .iter()
            .filter(|other| other.promotes_from.as_ref() == Some(&track.id))
    }

    /// The tracks a published release of `track` can be promoted to now.
    pub(super) fn can_promote_to(
        &self,
        track: &ReleaseTrack,
        version: &str,
    ) -> Vec<ReleaseTrackId> {
        let Ok(version) = track.parse_version(version) else {
            return Vec::new();
        };
        self.promoting_from(track)
            .filter(|target| self.promotion_target(target, &version).is_ok())
            .map(|target| target.id.clone())
            .collect()
    }

    /// The releases that were cut from the release `tag`.
    pub(super) fn promoted_to(&self, tag: &str) -> Vec<ReleaseReference> {
        self.records
            .iter()
            .filter(|record| {
                record
                    .cut
                    .as_ref()
                    .is_some_and(|cut| cut.promoted_from.as_deref() == Some(tag))
            })
            .filter_map(|record| {
                Some(ReleaseReference {
                    id:       record.id.to_string(),
                    track_id: record.track_id.clone(),
                    version:  record.version.clone(),
                    tag:      self.tag_of(record).ok()?,
                })
            })
            .collect()
    }

    /// The newest published release that `version` of `track` would be cut
    /// from: one of the track it promotes from with the same base version.
    pub(super) fn candidate_of(
        &self,
        track: &ReleaseTrack,
        version: &ReleaseVersion,
    ) -> Option<ReleaseReference> {
        let from = track.promotes_from.as_ref()?;
        let from = self.tracks.iter().find(|other| other.id == *from)?;
        let tag = self
            .tags_of(from)
            .into_iter()
            .rfind(|tag| tag.version.same_base(version))?;
        self.reference(&tag.tag)
    }

    /// The newest published release that can be promoted to `track`.
    pub(super) fn next_candidate(&self, track: &ReleaseTrack) -> Option<ReleaseReference> {
        let from = track.promotes_from.as_ref()?;
        let from = self.tracks.iter().find(|other| other.id == *from)?;
        let newest = self.tags_of(from).pop()?;
        self.promotion_target(track, &newest.version).ok()?;
        self.reference(&newest.tag)
    }

    /// The commit a cut of `record` pins when it does not come from the
    /// branch, with the tag it is on.
    pub(super) fn candidate_for(
        &self,
        track: &ReleaseTrack,
        record: &ReleaseRecord,
        version: &ReleaseVersion,
        source: &CutSource,
    ) -> Result<Option<(String, String)>, ApiError> {
        let Some(from) = &track.promotes_from else {
            return Ok(None);
        };
        let earlier = record
            .cut
            .as_ref()
            .and_then(|cut| cut.promoted_from.as_ref());
        let tag = match (source, earlier) {
            (CutSource::Branch, _) => return Ok(None),
            // Without a choice, the same candidate again after a run that failed.
            (CutSource::Candidate(tag), _) | (CutSource::Track, Some(tag)) => tag.clone(),
            (CutSource::Track, None) => {
                return Err(ApiError::with_code(
                    StatusCode::CONFLICT,
                    format!(
                        "releases of the {} track are promoted from the {from} track. Promote a \
                         published release of it, or cut this one from the branch on purpose with \
                         from_branch.",
                        track.id
                    ),
                    "promotion_required",
                ));
            }
            (CutSource::NewestCandidate, _) => {
                self.candidate_of(track, version)
                    .ok_or_else(|| {
                        ApiError::with_code(
                            StatusCode::UNPROCESSABLE_ENTITY,
                            format!(
                                "the {from} track has no published release of {} to promote",
                                version.base()
                            ),
                            "candidate_not_found",
                        )
                    })?
                    .tag
            }
        };
        let (candidate, candidate_track, candidate_version) = self.published(&tag)?;
        if candidate_track.id != *from || !candidate_version.same_base(version) {
            return Err(not_promotable(format!(
                "{} is not a release of {} on the {from} track",
                candidate.tag,
                version.base()
            )));
        }
        let commit = self
            .facts
            .commit(&tag)
            .ok_or_else(|| release_not_published(&tag))?
            .to_string();
        Ok(Some((tag, commit)))
    }
}

/// Add what `release` has to do with other tracks.
pub(super) fn add_promotion(board: &Board<'_>, track: &ReleaseTrack, release: &mut Release) {
    release.promoted_to = board.promoted_to(&release.tag);
    if release.publication.is_some() {
        release.can_promote_to = board.can_promote_to(track, &release.version);
    } else if release.cancelled_at.is_none() {
        release.candidate = track
            .parse_version(&release.version)
            .ok()
            .and_then(|version| board.candidate_of(track, &version));
    }
}

/// Promote the published release `reference` and return the release that was
/// cut. `Err` is a refusal, as an answer to the caller.
pub(in crate::server) async fn promote(
    state: Arc<AppState>,
    project: &Project,
    reference: &str,
    request: PromoteRequest,
    actor: Principal,
    headers: HeaderMap,
) -> Result<ReleaseId, Response> {
    let refuse = IntoResponse::into_response;
    let (candidate, track, target) = {
        let board = Board::load(&state, project, false).await.map_err(refuse)?;
        let (candidate, from, version) = board.published(reference).map_err(refuse)?;
        let track = target_track(&board, from, request.track.as_deref()).map_err(refuse)?;
        let target = board.promotion_target(track, &version).map_err(refuse)?;
        (candidate, track.id.clone(), target)
    };
    let planned = target.record.is_some();
    let id = if let Some(record) = target.record {
        record.id
    } else {
        let new = NewRelease {
            track_id:    track.clone(),
            version:     target.version,
            name:        None,
            target_date: None,
        };
        state
            .release_store()
            .create(&project.id, new, actor.clone(), Utc::now())
            .await
            .map_err(|err| refuse(ApiError::from(err)))?
            .id
    };
    let _held = hold(&state, &id).await;
    let cut = Box::pin(super::cut(
        Arc::clone(&state),
        project,
        &id,
        CutRequest {
            base_tag: request.base_tag,
            source:   CutSource::Candidate(candidate.tag.clone()),
            trigger:  request.trigger,
        },
        actor,
        headers,
    ))
    .await;
    match cut {
        Ok(record) => {
            tracing::info!(
                project = %project.id,
                release = %record.id,
                track = %track,
                candidate = %candidate.tag,
                "Release promoted"
            );
            Ok(record.id)
        }
        Err(response) => {
            if !planned {
                forget_unstarted(&state, project, &id).await;
            }
            Err(response)
        }
    }
}

/// Delete the release a refused promotion added, unless it was cut after all.
async fn forget_unstarted(state: &AppState, project: &Project, id: &ReleaseId) {
    let store = state.release_store();
    let deleted = match store.get(&project.id, id).await {
        Ok(Some(record)) if record.cut.is_none() => {
            store.delete(&project.id, id, &record.revision).await
        }
        Ok(_) => Ok(()),
        Err(err) => Err(err),
    };
    if let Err(err) = deleted {
        tracing::warn!(
            error = %collect(&err),
            project = %project.id,
            release = %id,
            "A release added for a refused promotion was left planned"
        );
    }
}

fn target_track<'b>(
    board: &'b Board<'_>,
    from: &'b ReleaseTrack,
    wanted: Option<&str>,
) -> Result<&'b ReleaseTrack, ApiError> {
    let promoting = board.promoting_from(from).collect::<Vec<_>>();
    if let Some(wanted) = wanted {
        let track = board.track(Some(wanted))?;
        if !promoting.iter().any(|promoting| promoting.id == track.id) {
            return Err(not_promotable(format!(
                "the {} track does not promote releases of the {} track",
                track.id, from.id
            )));
        }
        return Ok(track);
    }
    match promoting.as_slice() {
        [track] => Ok(track),
        [] => Err(not_promotable(format!(
            "no track promotes releases of the {} track",
            from.id
        ))),
        several => Err(ApiError::with_code(
            StatusCode::UNPROCESSABLE_ENTITY,
            format!(
                "several tracks promote releases of the {} track; name one: {}",
                from.id,
                several
                    .iter()
                    .map(|track| track.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "release_track_required",
        )),
    }
}
