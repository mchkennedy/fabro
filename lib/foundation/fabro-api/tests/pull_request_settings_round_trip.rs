use std::any::{TypeId, type_name};

use fabro_api::types::{
    ProjectWorkflow as ApiProjectWorkflow, PullRequestSettings as ApiPullRequestSettings,
};
use fabro_types::settings::run::{MergeStrategy, PullRequestSettings};
use serde_json::json;

#[test]
fn pull_request_settings_reuses_canonical_type() {
    assert_eq!(
        TypeId::of::<ApiPullRequestSettings>(),
        TypeId::of::<PullRequestSettings>(),
        "{} should be the same type as {}",
        type_name::<ApiPullRequestSettings>(),
        type_name::<PullRequestSettings>()
    );
}

#[test]
fn pull_request_settings_json_matches_openapi_shape() {
    let settings = PullRequestSettings {
        enabled:        true,
        draft:          false,
        auto_merge:     true,
        merge_strategy: MergeStrategy::Rebase,
    };
    let value = serde_json::to_value(&settings).unwrap();
    assert_eq!(
        value,
        json!({
            "enabled": true,
            "draft": false,
            "auto_merge": true,
            "merge_strategy": "rebase"
        })
    );
    assert_eq!(
        serde_json::from_value::<PullRequestSettings>(value).unwrap(),
        settings
    );
}

#[test]
fn project_workflow_pull_request_is_optional() {
    let without: ApiProjectWorkflow = serde_json::from_value(json!({
        "slug": "deliver",
        "description": null,
        "inputs": []
    }))
    .unwrap();
    assert_eq!(without.pull_request, None);
    assert!(
        serde_json::to_value(&without)
            .unwrap()
            .get("pull_request")
            .is_none()
    );

    let value = json!({
        "slug": "deliver",
        "description": "Ship it",
        "inputs": [],
        "pull_request": {
            "enabled": true,
            "draft": true,
            "auto_merge": false,
            "merge_strategy": "squash"
        }
    });
    let with: ApiProjectWorkflow = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(
        with.pull_request,
        Some(PullRequestSettings {
            enabled:        true,
            draft:          true,
            auto_merge:     false,
            merge_strategy: MergeStrategy::Squash,
        })
    );
    assert_eq!(serde_json::to_value(&with).unwrap(), value);
}
