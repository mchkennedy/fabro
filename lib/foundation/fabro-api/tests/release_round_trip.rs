//! The generated release types are the `fabro-release` ones, and their JSON
//! is what the OpenAPI schemas say.

use std::any::TypeId;

use fabro_api::types;
use serde_json::{Value, json};

fn validator(name: &str) -> jsonschema::Validator {
    let yaml: serde_yaml::Value = serde_yaml::from_str(include_str!(
        "../../../../docs/public/api-reference/fabro-api.yaml"
    ))
    .unwrap();
    let mut spec = serde_json::to_value(yaml).unwrap();
    spec["$ref"] = json!(format!("#/components/schemas/{name}"));
    jsonschema::validator_for(&spec).unwrap()
}

/// `value` is valid for the schema and comes back from the Rust type as it
/// went in; without any one of its required fields, or with a field the
/// schema does not have, the schema refuses it.
fn assert_parity<T: serde::Serialize + serde::de::DeserializeOwned>(name: &str, value: &Value) {
    let schema = validator(name);
    let errors = schema
        .iter_errors(value)
        .map(|error| error.to_string())
        .collect::<Vec<_>>();
    assert!(errors.is_empty(), "{name}: {errors:?}");
    let parsed: T = serde_json::from_value(value.clone()).unwrap_or_else(|err| {
        panic!("{name}: {err}");
    });
    assert_eq!(&serde_json::to_value(parsed).unwrap(), value, "{name}");

    if value.is_object() {
        let mut extra = value.clone();
        extra["not_a_field"] = json!(1);
        assert!(!schema.is_valid(&extra), "{name}");
        assert!(serde_json::from_value::<T>(extra).is_err(), "{name}");
    }
}

fn assert_same<A: 'static, B: 'static>() {
    assert_eq!(TypeId::of::<A>(), TypeId::of::<B>());
}

const SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const REVISION: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const RUN: &str = "01JNQVR7M0EJ5GKAT2SC4ERS1Z";

#[test]
fn release_api_types_are_the_domain_types() {
    assert_same::<types::ReleaseVersionScheme, fabro_release::ReleaseVersionScheme>();
    assert_same::<types::ReleaseTrack, fabro_release::ReleaseTrack>();
    assert_same::<types::ReplaceReleaseTrackRequest, fabro_release::ReleaseTrackReplace>();
    assert_same::<types::ReleaseStatus, fabro_release::ReleaseStatus>();
    assert_same::<types::Release, fabro_release::Release>();
    assert_same::<types::ReleaseRun, fabro_release::ReleaseRun>();
    assert_same::<types::ReleaseRunStage, fabro_release::ReleaseRunStage>();
    assert_same::<types::ReleasePublication, fabro_release::ReleasePublication>();
    assert_same::<types::ReleasePullRequest, fabro_release::ReleasePullRequest>();
    assert_same::<types::ReleaseChange, fabro_release::ReleaseChange>();
    assert_same::<types::ReleaseChangeAuthor, fabro_release::ReleaseChangeAuthor>();
    assert_same::<types::ReleaseChangePullRequest, fabro_release::ReleaseChangePullRequest>();
    assert_same::<types::ReleaseChangeRun, fabro_release::ReleaseChangeRun>();
    assert_same::<types::ReleaseChangeList, fabro_release::ReleaseChangeList>();
    assert_same::<types::UnreleasedChanges, fabro_release::UnreleasedChanges>();
    assert_same::<types::UntrackedTag, fabro_release::UntrackedTag>();
    assert_same::<types::CreateReleaseRequest, fabro_release::ReleaseDraft>();
    assert_same::<types::ReplaceReleaseRequest, fabro_release::ReleaseReplace>();
    assert_same::<types::TrackCut, fabro_release::TrackCut>();
    assert_same::<types::CreateReleaseTrackRequest, fabro_release::ReleaseTrackDraft>();
    assert_same::<types::ReleaseSchedule, fabro_release::ReleaseSchedule>();
    assert_same::<types::ReleaseCutRefusal, fabro_release::ReleaseCutRefusal>();
    assert_same::<types::ReleasePlan, fabro_release::ReleasePlan>();
    assert_same::<types::ReleaseReconciliation, fabro_release::ReleaseReconciliation>();
    assert_same::<types::ReconciledItem, fabro_release::ReconciledItem>();
    assert_same::<types::ReleaseCarryOver, fabro_release::ReleaseCarryOver>();
    assert_same::<types::PlanningCapabilities, fabro_release::PlanningCapabilities>();
    assert_same::<types::PlannedItemState, fabro_release::PlannedItemState>();
    assert_same::<types::PlannedItemRunLink, fabro_release::PlannedItemRunLink>();
    assert_same::<types::PullRequestState, fabro_release::PullRequestState>();
    assert_same::<types::PlannedItemPullRequest, fabro_release::PlannedItemPullRequest>();
    assert_same::<types::PlannedItemRun, fabro_release::PlannedItemRun>();
    assert_same::<types::PlannedItemShipment, fabro_release::PlannedItemShipment>();
    assert_same::<types::PlannedItem, fabro_release::PlannedItemDetail>();
    assert_same::<types::CreatePlannedItemRequest, fabro_release::PlannedItemDraft>();
    assert_same::<types::UpdatePlannedItemRequest, fabro_release::PlannedItemChange>();
    assert_same::<types::DeployedRevision, fabro_release::DeployedRevision>();
    assert_same::<types::DeploymentMatch, fabro_release::DeploymentMatch>();
    assert_same::<types::DeploymentState, fabro_release::DeploymentState>();
    assert_same::<types::DeploymentsUnavailable, fabro_release::DeploymentsUnavailable>();
    assert_same::<types::DeploymentsUnavailableCode, fabro_release::DeploymentsUnavailableCode>();
    assert_same::<types::ReleaseDeployment, fabro_release::ReleaseDeployment>();
    assert_same::<types::ReleaseDeployments, fabro_release::ReleaseDeployments>();
    assert_same::<types::ReleaseReference, fabro_release::ReleaseReference>();
    assert_same::<types::ReleaseRollback, fabro_release::ReleaseRollback>();
    assert_same::<types::RollbackPullRequest, fabro_release::RollbackPullRequest>();
    assert_same::<types::RollbackStatus, fabro_release::RollbackStatus>();
    assert_same::<types::ReleaseLanding, fabro_release::ReleaseLanding>();
    assert_same::<types::ReleaseLandingState, fabro_release::ReleaseLandingState>();
    assert_same::<types::ReleaseLevel, fabro_release::ReleaseLevel>();
    assert_same::<types::LevelMethod, fabro_release::LevelMethod>();
    assert_same::<types::BranchDivergence, fabro_release::BranchDivergence>();
    assert_same::<types::WrongBranchItem, fabro_release::WrongBranchItem>();
}

fn landing() -> Value {
    json!({
        "branch": "next",
        "into": "main",
        "state": "merged",
        "pull_request": {
            "number": 150,
            "url": "https://github.com/acme/web-app/pull/150",
            "state": "merged",
            "problem": null
        },
        "level": { "method": "merge_back", "problem": "next and main conflict" },
        "problem": null
    })
}

fn divergence() -> Value {
    json!({
        "branch": "next", "default_branch": "main", "exists": true, "ahead_by": 4, "behind_by": 1
    })
}

fn wrong_branch() -> Value {
    json!({
        "key": ID,
        "pull_request": { "number": 144, "url": "https://github.com/acme/web-app/pull/144" },
        "merged_into": "main",
        "expected": "next"
    })
}

fn track() -> Value {
    json!({
        "id": "beta",
        "revision": REVISION,
        "project_id": "web-app",
        "name": "Beta",
        "is_default": false,
        "tag_prefix": "v",
        "suffix": "beta",
        "version_scheme": "semver",
        "branch": "next",
        "workflow": "release",
        "cadence": "0 9 * * 4",
        "cut": "ask",
        "promotes_from": null,
        "deploy_target": "staging",
        "created_at": "2026-12-21T10:00:00Z",
        "updated_at": "2026-12-21T10:00:00Z"
    })
}

fn change() -> Value {
    json!({
        "commit": SHA,
        "title": "Add single sign-on",
        "author": { "name": "Ada", "login": "ada" },
        "committed_at": "2026-12-21T10:00:00Z",
        "pull_request": { "number": 142, "url": "https://github.com/acme/web-app/pull/142" },
        "run": { "id": RUN, "title": "Add SSO", "workflow": "implement", "cost_usd_micros": 1_840_000 }
    })
}

fn bare_change() -> Value {
    json!({
        "commit": SHA,
        "title": "Fix typo",
        "author": { "name": "Ada", "login": null },
        "committed_at": null,
        "pull_request": null,
        "run": null
    })
}

fn run() -> Value {
    json!({
        "id": RUN,
        "title": "Release v1.4.0",
        "status": { "kind": "blocked", "blocked_reason": "human_input_required" },
        "stage": { "id": "approval@1", "label": "Approve" },
        "question": {
            "id": "q-1",
            "text": "Publish v1.4.0?",
            "stage": "approval",
            "question_type": "multiple_choice",
            "options": [{ "key": "approve", "label": "Approve" }],
            "allow_freeform": false
        },
        "failure": null,
        "created_at": "2026-12-21T10:00:00Z",
        "completed_at": null
    })
}

fn publication() -> Value {
    json!({
        "commit": SHA,
        "url": "https://github.com/acme/web-app/releases/tag/v1.4.0",
        "published_at": "2026-12-21T12:00:00Z",
        "notes": "Faster checkout"
    })
}

fn release_pull_request() -> Value {
    json!({
        "number": 143,
        "url": "https://github.com/acme/web-app/pull/143",
        "state": "open",
        "problem": "pull request #143 merges into next and not into main"
    })
}

fn release() -> Value {
    json!({
        "id": "01kd0xw7v4q3z8m2n5p6r7s8t9",
        "recorded": true,
        "revision": REVISION,
        "project_id": "web-app",
        "track_id": "production",
        "name": "Faster checkout",
        "version": "1.4.0",
        "tag": "v1.4.0",
        "prerelease": false,
        "target_date": "2027-01-15",
        "status": "waiting_for_approval",
        "run": run(),
        "pull_request": release_pull_request(),
        "base_tag": "v1.3.0",
        "head_sha": SHA,
        "publication": publication(),
        "promoted_from": reference(),
        "promoted_to": [reference()],
        "can_promote_to": ["production"],
        "candidate": reference(),
        "deployments": deployments(),
        "landing": landing(),
        "divergence": divergence(),
        "rollbacks": [rollback()],
        "change_count": 2,
        "changes": { "data": [change(), bare_change()], "truncated": true },
        "schedule": schedule(),
        "plan": plan(),
        "cancelled_at": "2026-12-21T12:00:00Z",
        "created_by": { "kind": "system", "system_kind": "engine" },
        "created_at": "2026-12-21T10:00:00Z",
        "updated_at": "2026-12-21T10:00:00Z"
    })
}

const ID: &str = "01kd0xw7v4q3z8m2n5p6r7s8t9";

fn schedule() -> Value {
    json!({
        "due_at": "2027-01-15T00:00:00Z",
        "due": true,
        "automatic": true,
        "refusal": {
            "code": "workflow_not_found",
            "detail": "The repository has no release workflow.",
            "at": "2027-01-15T00:00:30Z",
            "retry_at": "2027-01-15T01:00:30Z"
        }
    })
}

fn capabilities() -> Value {
    json!({ "create": true, "edit": true, "assign": true, "reorder": false, "delete": true })
}

fn item() -> Value {
    json!({
        "provider": "fabro",
        "key": ID,
        "title": "Saved carts",
        "slug": "saved-carts",
        "url": "https://github.com/acme/web-app/issues/341",
        "release_id": ID,
        "position": 0,
        "state": "in_review",
        "runs": [{
            "id": RUN,
            "title": "Deliver saved carts",
            "workflow": "deliver",
            "status": { "kind": "succeeded", "reason": "completed" },
            "link": "started",
            "pull_request": {
                "number": 142,
                "url": "https://github.com/acme/web-app/pull/142",
                "state": "open"
            },
            "created_at": "2026-12-21T10:00:00Z"
        }],
        "shipped_in": [{ "track_id": "beta", "version": "1.4.0-beta.1", "tag": "v1.4.0-beta.1" }]
    })
}

fn plan() -> Value {
    json!({
        "provider": "fabro",
        "capabilities": capabilities(),
        "unavailable": null,
        "items": [item()],
        "reconciliation": {
            "included": [{
                "item": item(),
                "commits": [SHA],
                "earlier_release": null,
                "carry_over": null
            }],
            "missing": [{
                "item": item(),
                "commits": [],
                "earlier_release": null,
                "carry_over": {
                    "release_id": ID,
                    "version": "1.5.0",
                    "chosen": true,
                    "moved_at": null
                }
            }],
            "unplanned": [SHA],
            "wrong_branch": [wrong_branch()]
        }
    })
}

fn reference() -> Value {
    json!({
        "id": ID, "track_id": "beta", "version": "1.4.0-beta.2", "tag": "v1.4.0-beta.2"
    })
}

fn deployments() -> Value {
    json!({
        "unavailable": { "code": "github_error", "detail": "GitHub could not be read" },
        "truncated": true,
        "data": [{
            "id": 2_541_889_301_u64,
            "target": "production",
            "state": "replaced",
            "matched_by": "tag",
            "commit": SHA,
            "created_at": "2026-12-21T10:00:00Z",
            "deployed_at": "2026-12-21T10:05:00Z",
            "ended_at": "2026-12-22T10:05:00Z",
            "replaced": {
                "commit": SHA, "release": null, "deployed_at": "2026-12-20T10:05:00Z"
            },
            "replaced_by": {
                "commit": SHA, "release": reference(), "deployed_at": "2026-12-22T10:05:00Z"
            },
            "url": "https://app.example.com",
            "log_url": null
        }]
    })
}

fn rollback() -> Value {
    json!({
        "run_id": RUN,
        "to": reference(),
        "deploy_target": "production",
        "status": "revert_proposed",
        "pull_request": { "number": 151, "url": "https://github.com/acme/web-app/pull/151" },
        "run": run(),
        "started_by": { "kind": "system", "system_kind": "engine" },
        "created_at": "2026-12-21T10:00:00Z"
    })
}

fn outside_release() -> Value {
    json!({
        "id": "v1.3.0",
        "recorded": false,
        "revision": null,
        "project_id": "web-app",
        "track_id": "production",
        "name": null,
        "version": "1.3.0",
        "tag": "v1.3.0",
        "prerelease": false,
        "target_date": null,
        "status": "published",
        "run": null,
        "pull_request": null,
        "base_tag": null,
        "head_sha": SHA,
        "publication": { "commit": SHA, "url": null, "published_at": null, "notes": null },
        "promoted_from": null,
        "promoted_to": [],
        "can_promote_to": [],
        "candidate": null,
        "deployments": { "unavailable": null, "truncated": false, "data": [] },
        "landing": null,
        "divergence": null,
        "rollbacks": [],
        "change_count": null,
        "changes": null,
        "schedule": null,
        "plan": null,
        "cancelled_at": null,
        "created_by": null,
        "created_at": null,
        "updated_at": null
    })
}

#[test]
fn release_types_and_schemas_agree() {
    assert_parity::<types::ReleaseTrack>("ReleaseTrack", &track());
    assert_parity::<types::ReleaseRun>("ReleaseRun", &run());
    assert_parity::<types::ReleaseRunStage>("ReleaseRunStage", &run()["stage"]);
    assert_parity::<types::ReleasePublication>("ReleasePublication", &publication());
    assert_parity::<types::ReleasePullRequest>("ReleasePullRequest", &release_pull_request());
    assert_parity::<types::ReleaseChange>("ReleaseChange", &change());
    assert_parity::<types::ReleaseChange>("ReleaseChange", &bare_change());
    assert_parity::<types::ReleaseChangeAuthor>("ReleaseChangeAuthor", &change()["author"]);
    assert_parity::<types::ReleaseChangePullRequest>(
        "ReleaseChangePullRequest",
        &change()["pull_request"],
    );
    assert_parity::<types::ReleaseChangeRun>("ReleaseChangeRun", &change()["run"]);
    assert_parity::<types::ReleaseChangeList>("ReleaseChangeList", &release()["changes"]);
    assert_parity::<types::Release>("Release", &release());
    assert_parity::<types::Release>("Release", &outside_release());
    assert_parity::<types::ReleaseReference>("ReleaseReference", &reference());
    assert_parity::<types::ReleaseDeployments>("ReleaseDeployments", &deployments());
    assert_parity::<types::DeploymentsUnavailable>(
        "DeploymentsUnavailable",
        &deployments()["unavailable"],
    );
    let deployment = deployments()["data"][0].clone();
    assert_parity::<types::ReleaseDeployment>("ReleaseDeployment", &deployment);
    assert_parity::<types::DeployedRevision>("DeployedRevision", &deployment["replaced_by"]);
    assert_parity::<types::ReleaseRollback>("ReleaseRollback", &rollback());
    assert_parity::<types::RollbackPullRequest>("RollbackPullRequest", &rollback()["pull_request"]);
    assert_parity::<types::ReleaseSchedule>("ReleaseSchedule", &schedule());
    assert_parity::<types::ReleaseCutRefusal>("ReleaseCutRefusal", &schedule()["refusal"]);
    assert_parity::<types::ReleasePlan>("ReleasePlan", &plan());
    let reconciliation = plan()["reconciliation"].clone();
    assert_parity::<types::ReleaseReconciliation>("ReleaseReconciliation", &reconciliation);
    assert_parity::<types::ReconciledItem>("ReconciledItem", &reconciliation["included"][0]);
    assert_parity::<types::ReleaseCarryOver>(
        "ReleaseCarryOver",
        &reconciliation["missing"][0]["carry_over"],
    );
    assert_parity::<types::PlanningCapabilities>("PlanningCapabilities", &capabilities());
    assert_parity::<types::PlannedItem>("PlannedItem", &item());
    assert_parity::<types::PlannedItemRun>("PlannedItemRun", &item()["runs"][0]);
    assert_parity::<types::PlannedItemPullRequest>(
        "PlannedItemPullRequest",
        &item()["runs"][0]["pull_request"],
    );
    assert_parity::<types::PlannedItemShipment>("PlannedItemShipment", &item()["shipped_in"][0]);
    assert_parity::<types::UntrackedTag>(
        "UntrackedTag",
        &json!({ "name": "release-41", "commit": SHA }),
    );
    assert_parity::<types::UnreleasedChanges>(
        "UnreleasedChanges",
        &json!({
            "track": track(),
            "branch": "main",
            "base_tag": "v1.3.0",
            "base_commit": SHA,
            "head_commit": SHA,
            "suggested_version": "1.4.0",
            "candidate": reference(),
            "changes": release()["changes"],
            "divergence": divergence()
        }),
    );
    assert_parity::<types::ReleaseLanding>("ReleaseLanding", &landing());
    assert_parity::<types::ReleaseLevel>("ReleaseLevel", &landing()["level"]);
    assert_parity::<types::BranchDivergence>("BranchDivergence", &divergence());
    assert_parity::<types::WrongBranchItem>("WrongBranchItem", &wrong_branch());
}

#[test]
fn request_types_and_schemas_agree() {
    assert_parity::<types::ReplaceReleaseTrackRequest>(
        "ReplaceReleaseTrackRequest",
        &json!({
            "name": "Production",
            "tag_prefix": "v",
            "version_scheme": "calver",
            "branch": "main",
            "workflow": "release"
        }),
    );
    assert_parity::<types::ReplaceReleaseTrackRequest>(
        "ReplaceReleaseTrackRequest",
        &json!({
            "name": "Production",
            "tag_prefix": "v",
            "version_scheme": "semver",
            "workflow": "release",
            "cadence": null,
            "cut": "ask",
            "promotes_from": "beta",
            "deploy_target": null,
            "is_default": true
        }),
    );
    assert_parity::<types::ReplaceReleaseTrackRequest>(
        "ReplaceReleaseTrackRequest",
        &json!({
            "name": "Production",
            "tag_prefix": "v",
            "version_scheme": "semver",
            "branch": null,
            "workflow": "release"
        }),
    );
    let track: types::CreateReleaseTrackRequest = serde_json::from_value(json!({
        "name": "Beta", "suffix": "beta"
    }))
    .unwrap();
    assert_eq!(track.cut, types::TrackCut::Automatic);
    assert_parity::<types::CreateReleaseTrackRequest>(
        "CreateReleaseTrackRequest",
        &json!({
            "id": "beta",
            "name": "Beta",
            "suffix": "beta",
            "tag_prefix": "v",
            "version_scheme": "semver",
            "branch": "main",
            "workflow": "release",
            "cadence": "0 9 * * 4",
            "cut": "ask",
            "promotes_from": "production",
            "deploy_target": "staging",
            "is_default": false
        }),
    );
    assert_parity::<types::CreatePlannedItemRequest>(
        "CreatePlannedItemRequest",
        &json!({ "title": "Saved carts" }),
    );
    assert_parity::<types::CreatePlannedItemRequest>(
        "CreatePlannedItemRequest",
        &json!({
            "title": "Saved carts",
            "slug": "saved-carts",
            "issue_number": 341,
            "release_id": ID,
            "position": 0
        }),
    );
    assert_parity::<types::UpdatePlannedItemRequest>("UpdatePlannedItemRequest", &json!({}));
    // A null field clears, and is not the same as one that is left out.
    assert_parity::<types::UpdatePlannedItemRequest>(
        "UpdatePlannedItemRequest",
        &json!({ "title": "Carts", "slug": null, "issue_number": null, "release_id": null, "position": 2 }),
    );
    assert_parity::<types::CreateReleaseRequest>("CreateReleaseRequest", &json!({}));
    assert_parity::<types::CreateReleaseRequest>(
        "CreateReleaseRequest",
        &json!({
            "track": "production",
            "version": "1.4.0",
            "name": "Faster checkout",
            "target_date": "2027-01-15"
        }),
    );
    assert_parity::<types::ReplaceReleaseRequest>(
        "ReplaceReleaseRequest",
        &json!({
            "version": "1.4.0",
            "name": "Faster checkout",
            "target_date": "2027-01-15",
            "cancelled": false
        }),
    );
    // An omitted optional field and a null one are the same request.
    let nulls: types::ReplaceReleaseRequest = serde_json::from_value(json!({
        "version": "1.4.0", "name": null, "target_date": null, "cancelled": false
    }))
    .unwrap();
    assert_eq!(nulls.name, None);
}

#[test]
fn enum_values_are_the_schema_ones() {
    for status in [
        "planned",
        "in_progress",
        "waiting_for_approval",
        "approved",
        "failed",
        "published",
        "deployed",
        "cancelled",
    ] {
        assert_parity::<types::ReleaseStatus>("ReleaseStatus", &json!(status));
    }
    for state in [
        "planned",
        "shaping",
        "building",
        "in_review",
        "merged",
        "released",
    ] {
        assert_parity::<types::PlannedItemState>("PlannedItemState", &json!(state));
    }
    for link in ["started", "attached", "matched"] {
        assert_parity::<types::PlannedItemRunLink>("PlannedItemRunLink", &json!(link));
    }
    for state in ["open", "merged", "closed", "unknown"] {
        assert_parity::<types::PullRequestState>("PullRequestState", &json!(state));
    }
    for state in ["in_progress", "current", "replaced", "inactive", "failed"] {
        assert_parity::<types::DeploymentState>("DeploymentState", &json!(state));
    }
    for how in ["tag", "commit"] {
        assert_parity::<types::DeploymentMatch>("DeploymentMatch", &json!(how));
    }
    for code in ["missing_permission", "github_error"] {
        assert_parity::<types::DeploymentsUnavailableCode>(
            "DeploymentsUnavailableCode",
            &json!(code),
        );
    }
    for status in [
        "in_progress",
        "waiting_for_approval",
        "revert_proposed",
        "rolled_back",
        "failed",
    ] {
        assert_parity::<types::RollbackStatus>("RollbackStatus", &json!(status));
    }
    for event in [
        "run.started",
        "run.completed",
        "run.failed",
        "release.waiting",
        "release.published",
        "release.deployed",
        "release.failed",
        "release.rolled_back",
    ] {
        assert_parity::<types::ProjectNotifyEvent>("ProjectNotifyEvent", &json!(event));
    }
    for state in ["not_opened", "open", "closed", "merged", "landed"] {
        assert_parity::<types::ReleaseLandingState>("ReleaseLandingState", &json!(state));
    }
    for method in ["fast_forward", "merge_back", "none"] {
        assert_parity::<types::LevelMethod>("LevelMethod", &json!(method));
    }
    for cut in ["automatic", "ask"] {
        assert_parity::<types::TrackCut>("TrackCut", &json!(cut));
    }
    for scheme in ["semver", "calver"] {
        assert_parity::<types::ReleaseVersionScheme>("ReleaseVersionScheme", &json!(scheme));
    }
}

#[test]
fn a_release_page_carries_its_untracked_tags() {
    assert_parity::<types::PaginatedReleaseList>(
        "PaginatedReleaseList",
        &json!({
            "data": [release(), outside_release()],
            "meta": { "has_more": false, "total": 2 },
            "untracked_tags": {
                "data": [{ "name": "release-41", "commit": SHA }],
                "total": 1
            }
        }),
    );
}

fn metrics_point() -> Value {
    json!({
        "release": reference(),
        "recorded": true,
        "released_at": "2026-11-02T10:00:00Z",
        "changes": 12,
        "truncated": false,
        "changes_with_run": 10,
        "lead_time_seconds": 259_200,
        "deploy_lead_time_seconds": null,
        "unplanned": 2,
        "cuts": 1,
        "rollbacks": 0,
        "gate_answers": 1,
        "cost_usd_micros": 48_200_000,
        "unpriced_runs": 0
    })
}

fn metrics() -> Value {
    let gaps = json!([{ "reason": "changes_unknown", "releases": 1 }]);
    json!({
        "track_id": "production",
        "from": "2026-09-22T00:00:00Z",
        "to": "2026-12-21T00:00:00Z",
        "releases": 3,
        "undated": 0,
        "lead_time": {
            "covered": 2,
            "left_out": gaps,
            "changes": 20,
            "changes_without_run": 3,
            "median_seconds": 259_200
        },
        "deploy_lead_time": null,
        "unplanned": { "covered": 2, "left_out": [], "count": 4, "of": 22 },
        "recut": { "covered": 3, "left_out": [], "count": 1, "of": 3 },
        "rolled_back": { "covered": 3, "left_out": [], "count": 0, "of": 3 },
        "gate_answers": { "covered": 3, "left_out": [], "total": 4 },
        "cost": {
            "covered": 2,
            "left_out": gaps,
            "median_usd_micros": 48_200_000,
            "total_usd_micros": 96_400_000,
            "unpriced_runs": 1
        },
        "series": [metrics_point()]
    })
}

#[test]
fn release_metrics_are_the_domain_types() {
    assert_same::<types::ReleaseMetrics, fabro_release::ReleaseMetrics>();
    assert_same::<types::ReleaseMetricsPoint, fabro_release::ReleaseMetricsPoint>();
    assert_same::<types::MetricGap, fabro_release::MetricGap>();
    assert_same::<types::MetricGapCount, fabro_release::MetricGapCount>();
    assert_same::<types::LeadTimeMeasure, fabro_release::LeadTimeMeasure>();
    assert_same::<types::ShareMeasure, fabro_release::ShareMeasure>();
    assert_same::<types::TallyMeasure, fabro_release::TallyMeasure>();
    assert_same::<types::CostMeasure, fabro_release::CostMeasure>();

    assert_parity::<types::ReleaseMetrics>("ReleaseMetrics", &metrics());
    let mut deploying = metrics();
    deploying["deploy_lead_time"] = deploying["lead_time"].clone();
    deploying["from"] = Value::Null;
    assert_parity::<types::ReleaseMetrics>("ReleaseMetrics", &deploying);
    assert_parity::<types::ReleaseMetricsPoint>("ReleaseMetricsPoint", &metrics_point());
    assert_parity::<types::LeadTimeMeasure>("LeadTimeMeasure", &metrics()["lead_time"]);
    assert_parity::<types::ShareMeasure>("ShareMeasure", &metrics()["unplanned"]);
    assert_parity::<types::TallyMeasure>("TallyMeasure", &metrics()["gate_answers"]);
    assert_parity::<types::CostMeasure>("CostMeasure", &metrics()["cost"]);
    assert_parity::<types::MetricGapCount>("MetricGapCount", &metrics()["cost"]["left_out"][0]);
    for gap in [
        "undated",
        "not_recorded",
        "run_missing",
        "changes_unknown",
        "changes_truncated",
        "no_run_changes",
        "not_deployed",
        "nothing_planned",
        "plan_unavailable",
        "no_cost",
    ] {
        assert_parity::<types::MetricGap>("MetricGap", &json!(gap));
    }
}
