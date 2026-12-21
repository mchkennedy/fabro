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
    assert_same::<types::ReleaseChange, fabro_release::ReleaseChange>();
    assert_same::<types::ReleaseChangeAuthor, fabro_release::ReleaseChangeAuthor>();
    assert_same::<types::ReleaseChangePullRequest, fabro_release::ReleaseChangePullRequest>();
    assert_same::<types::ReleaseChangeRun, fabro_release::ReleaseChangeRun>();
    assert_same::<types::ReleaseChangeList, fabro_release::ReleaseChangeList>();
    assert_same::<types::UnreleasedChanges, fabro_release::UnreleasedChanges>();
    assert_same::<types::UntrackedTag, fabro_release::UntrackedTag>();
    assert_same::<types::CreateReleaseRequest, fabro_release::ReleaseDraft>();
    assert_same::<types::ReplaceReleaseRequest, fabro_release::ReleaseReplace>();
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
        "run": { "id": RUN, "title": "Add SSO", "workflow": "implement" }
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
        "base_tag": "v1.3.0",
        "head_sha": SHA,
        "publication": publication(),
        "change_count": 2,
        "changes": { "data": [change(), bare_change()], "truncated": true },
        "cancelled_at": "2026-12-21T12:00:00Z",
        "created_by": { "kind": "system", "system_kind": "engine" },
        "created_at": "2026-12-21T10:00:00Z",
        "updated_at": "2026-12-21T10:00:00Z"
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
        "base_tag": null,
        "head_sha": SHA,
        "publication": { "commit": SHA, "url": null, "published_at": null, "notes": null },
        "change_count": null,
        "changes": null,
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
            "changes": release()["changes"]
        }),
    );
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
        "failed",
        "published",
        "cancelled",
    ] {
        assert_parity::<types::ReleaseStatus>("ReleaseStatus", &json!(status));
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
