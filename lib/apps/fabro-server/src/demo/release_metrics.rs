//! Release metrics in demo mode: a history for each track of `api-server`,
//! worked out by the same definitions as on a real server.
//!
//! Production has three months of releases of every kind, one of them with
//! changes not worked out. Beta has three, so the page's thin-data state can
//! be seen. Each release is one the demo's release list has, with the same
//! date and the same record or none. The demo's releases are dated in
//! early 2026, so the period ends at [`DEMO_NOW`] and not today.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Duration, Utc};
use fabro_project::Project;
use fabro_release::{
    MAX_METRICS_DAYS, MeasuredChange, MeasuredChanges, MeasuredPlan, MeasuredRelease, MeasuredRun,
    MetricsScope, ReleaseReference, ReleaseTrack, release_metrics,
};
use fabro_types::RunId;

use super::projects::find;
use super::releases::{find_release, find_track};
use super::ts;
use crate::error::ApiError;
use crate::principal_middleware::RequiredUser;
use crate::server::AppState;

/// The end of every demo period: a few days after the demo's last release.
const DEMO_NOW: &str = "2026-03-10T12:00:00Z";
const HOUR: i64 = 3600;

#[derive(serde::Deserialize)]
pub(crate) struct MetricsParams {
    #[serde(default)]
    track:   Option<String>,
    #[serde(default = "default_days")]
    days:    u32,
    #[serde(default)]
    release: Option<String>,
}

fn default_days() -> u32 {
    90
}

/// A release as the demo describes it.
struct Demo {
    version:   &'static str,
    at:        &'static str,
    recorded:  bool,
    /// Hours from each change's first run to the release; `None` for a
    /// change no run made.
    changes:   Option<&'static [Option<i64>]>,
    /// How many of the changes no planned item had; `None` with no plan.
    unplanned: Option<usize>,
    /// Hours from the release to its deployment.
    deployed:  Option<i64>,
    /// Answers in each release run; more than one run is a release cut again.
    cuts:      &'static [u32],
    rollbacks: u32,
    truncated: bool,
}

const PRODUCTION: &[Demo] = &[
    Demo {
        version:   "1.0.0",
        at:        "2025-12-15T10:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(30), Some(52), Some(140), None]),
        unplanned: Some(1),
        deployed:  Some(3),
        cuts:      &[1],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.0.1",
        at:        "2025-12-22T15:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(20), Some(26)]),
        unplanned: Some(2),
        deployed:  Some(2),
        cuts:      &[1],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.1.0",
        at:        "2026-01-06T10:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(48), Some(75), Some(96), Some(160), Some(200), None]),
        unplanned: Some(1),
        deployed:  Some(5),
        cuts:      &[2, 1],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.1.1",
        at:        "2026-01-09T18:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(9)]),
        unplanned: None,
        deployed:  Some(1),
        cuts:      &[1],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.2.0",
        at:        "2026-01-20T10:00:00Z",
        recorded:  false,
        changes:   None,
        unplanned: None,
        deployed:  Some(4),
        cuts:      &[],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.2.1",
        at:        "2026-01-28T09:00:00Z",
        recorded:  false,
        changes:   Some(&[None, Some(18)]),
        unplanned: None,
        deployed:  Some(1),
        cuts:      &[],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.3.0",
        at:        "2026-02-10T10:00:00Z",
        recorded:  false,
        changes:   Some(&[None]),
        unplanned: None,
        deployed:  Some(3),
        cuts:      &[],
        rollbacks: 1,
        truncated: false,
    },
    Demo {
        version:   "1.4.0",
        at:        "2026-02-25T10:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(22), Some(50)]),
        unplanned: Some(1),
        deployed:  Some(2),
        cuts:      &[1],
        rollbacks: 1,
        truncated: false,
    },
];

const BETA: &[Demo] = &[
    Demo {
        version:   "1.4.0-beta.1",
        at:        "2026-02-23T14:00:00Z",
        recorded:  false,
        changes:   Some(&[Some(40)]),
        unplanned: None,
        deployed:  None,
        cuts:      &[],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.4.0-beta.2",
        at:        "2026-02-24T16:00:00Z",
        recorded:  false,
        changes:   Some(&[Some(30)]),
        unplanned: None,
        deployed:  Some(1),
        cuts:      &[],
        rollbacks: 0,
        truncated: false,
    },
    Demo {
        version:   "1.6.0-beta.1",
        at:        "2026-03-05T11:00:00Z",
        recorded:  true,
        changes:   Some(&[Some(30)]),
        unplanned: Some(0),
        deployed:  Some(1),
        cuts:      &[1],
        rollbacks: 0,
        truncated: false,
    },
];

fn run(at: DateTime<Utc>, cost: u64, answers: u32) -> MeasuredRun {
    MeasuredRun {
        id: RunId::new(),
        created_at: at,
        cost_usd_micros: Some(cost),
        answers,
    }
}

fn measured(project: &Project, track: &ReleaseTrack, demo: &Demo) -> MeasuredRelease {
    let tag = track.tag_of(demo.version);
    let released_at = ts(demo.at);
    let id = find_release(project, &tag).map_or_else(|_| tag.clone(), |release| release.id);
    let changes = match demo.changes {
        None => MeasuredChanges::Unknown,
        Some(hours) => MeasuredChanges::Known {
            list:      hours
                .iter()
                .enumerate()
                .map(|(index, hours)| MeasuredChange {
                    first_run: hours.map(|hours| {
                        let cost = 900_000 + u64::try_from(hours).unwrap_or(0) * 40_000;
                        run(released_at - Duration::seconds(hours * HOUR), cost, 0)
                    }),
                    planned:   demo.unplanned.is_some_and(|unplanned| index >= unplanned),
                })
                .collect(),
            truncated: demo.truncated,
        },
    };
    MeasuredRelease {
        reference: ReleaseReference {
            id,
            track_id: track.id.clone(),
            version: demo.version.to_string(),
            tag,
        },
        recorded: demo.recorded,
        released_at: Some(released_at),
        deployed_at: demo
            .deployed
            .map(|hours| released_at + Duration::seconds(hours * HOUR)),
        changes,
        plan: if demo.unplanned.is_some() {
            MeasuredPlan::Planned
        } else {
            MeasuredPlan::NothingPlanned
        },
        release_runs: demo
            .cuts
            .iter()
            .map(|answers| run(released_at - Duration::hours(6), 1_400_000, *answers))
            .collect(),
        rollbacks: demo.rollbacks,
    }
}

fn history(project: &Project, track: &ReleaseTrack) -> Vec<MeasuredRelease> {
    if project.id.as_str() != "api-server" {
        return Vec::new();
    }
    let demos = if track.is_prerelease() {
        BETA
    } else {
        PRODUCTION
    };
    demos
        .iter()
        .map(|demo| measured(project, track, demo))
        .collect()
}

fn check_period(days: u32) -> Result<(), ApiError> {
    if (1..=MAX_METRICS_DAYS).contains(&days) {
        return Ok(());
    }
    Err(ApiError::with_code(
        StatusCode::BAD_REQUEST,
        format!("days must be between 1 and {MAX_METRICS_DAYS}"),
        "invalid_period",
    ))
}

pub(crate) async fn get_release_metrics(
    _auth: RequiredUser,
    State(_state): State<Arc<AppState>>,
    Path(id): Path<String>,
    Query(params): Query<MetricsParams>,
) -> Result<Response, ApiError> {
    check_period(params.days)?;
    let project = find(&id)?;
    let now = ts(DEMO_NOW);
    let (track, releases, from) = if let Some(reference) = params.release.as_deref() {
        let release = find_release(&project, reference)?;
        let track = find_track(&project, Some(release.track_id.as_str()))?;
        let mut one = history(&project, &track)
            .into_iter()
            .filter(|measured| measured.reference.tag == release.tag)
            .collect::<Vec<_>>();
        if one.is_empty() {
            // A release the demo has no figures for: nothing is known.
            one.push(MeasuredRelease {
                reference:    ReleaseReference {
                    id:       release.id.clone(),
                    track_id: release.track_id.clone(),
                    version:  release.version.clone(),
                    tag:      release.tag.clone(),
                },
                recorded:     release.recorded,
                released_at:  release
                    .publication
                    .as_ref()
                    .and_then(|publication| publication.published_at),
                deployed_at:  None,
                changes:      MeasuredChanges::Unknown,
                plan:         MeasuredPlan::NothingPlanned,
                release_runs: Vec::new(),
                rollbacks:    0,
            });
        }
        (track, one, None)
    } else {
        let track = find_track(&project, params.track.as_deref())?;
        let releases = history(&project, &track);
        let from = now - Duration::days(i64::from(params.days));
        (track, releases, Some(from))
    };
    Ok(Json(release_metrics(&MetricsScope {
        track_id: track.id.clone(),
        deploys: track.deploy_target.is_some(),
        from,
        to: now,
        releases: &releases,
    }))
    .into_response())
}
