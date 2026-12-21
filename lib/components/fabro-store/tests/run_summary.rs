//! The run summary's change (`Run.diff`): the run's diff once it
//! concluded, else the latest checkpoint's change against the run's base,
//! else, for checkpoints recorded before that was kept, the latest stage's
//! own diff.

use chrono::{TimeZone, Utc};
use fabro_store::{RunProjection, build_summary};
use fabro_types::{
    Checkpoint, CheckpointRecord, Conclusion, DiffSummary, RunDiff, RunId, StageOutcome,
    test_support,
};

fn summary(files_changed: i64, additions: i64, deletions: i64) -> DiffSummary {
    DiffSummary {
        files_changed,
        additions,
        deletions,
    }
}

fn projection() -> (RunProjection, RunId) {
    let spec = test_support::test_run_spec();
    let run_id = spec.run_id;
    let created = Utc
        .with_ymd_and_hms(2026, 12, 20, 12, 0, 0)
        .single()
        .expect("a representable instant");
    (
        RunProjection::new("Deliver".to_string(), spec, created),
        run_id,
    )
}

/// A checkpoint of `node` with its own diff and, when recorded, its change
/// against the run's base.
fn checkpoint(
    seq: u32,
    node: &str,
    stage: Option<DiffSummary>,
    cumulative: Option<DiffSummary>,
) -> CheckpointRecord {
    CheckpointRecord {
        seq,
        checkpoint: Checkpoint {
            timestamp:      Utc
                .with_ymd_and_hms(2026, 12, 20, 12, 0, seq)
                .single()
                .expect("a representable instant"),
            current_node:   node.to_string(),
            git_commit_sha: Some(format!("sha{seq}")),
        },
        diff: RunDiff {
            patch:   None,
            summary: stage,
        },
        cumulative_diff_summary: cumulative,
    }
}

/// A stage that changed nothing (a gate after the editing stage) leaves the
/// run's change as the editing stage made it, not `+0 -0 in 0 files`.
#[test]
fn mid_run_the_latest_cumulative_change_stands_over_an_empty_stage_diff() {
    let (mut state, run_id) = projection();
    state.checkpoints.extend([
        checkpoint(
            1,
            "spec.write",
            Some(summary(2, 40, 3)),
            Some(summary(2, 40, 3)),
        ),
        checkpoint(
            2,
            "spec.spec_exists",
            Some(summary(0, 0, 0)),
            Some(summary(2, 40, 3)),
        ),
        checkpoint(
            3,
            "spec.gate",
            Some(summary(0, 0, 0)),
            Some(summary(2, 40, 3)),
        ),
    ]);

    assert_eq!(build_summary(&state, &run_id).diff, Some(summary(2, 40, 3)));
}

/// Once the run concluded, its own diff is the run's change.
#[test]
fn the_concluded_runs_diff_wins_over_every_checkpoint() {
    let (mut state, run_id) = projection();
    state.checkpoints.push(checkpoint(
        1,
        "implement",
        Some(summary(1, 5, 0)),
        Some(summary(3, 12, 4)),
    ));
    let mut conclusion = Conclusion::outcome_only(
        Utc.with_ymd_and_hms(2026, 12, 20, 13, 0, 0)
            .single()
            .expect("a representable instant"),
        StageOutcome::Succeeded,
        None,
    );
    conclusion.diff.summary = Some(summary(4, 20, 6));
    state.conclusion = Some(conclusion);

    assert_eq!(build_summary(&state, &run_id).diff, Some(summary(4, 20, 6)));
}

/// A checkpoint that could not measure its change (a nested workspace's)
/// does not hide the latest one that did.
#[test]
fn the_latest_checkpoint_that_measured_its_change_stands() {
    let (mut state, run_id) = projection();
    state.checkpoints.extend([
        checkpoint(
            1,
            "implement",
            Some(summary(2, 9, 1)),
            Some(summary(2, 9, 1)),
        ),
        checkpoint(2, "branch", Some(summary(1, 1, 0)), None),
    ]);

    assert_eq!(build_summary(&state, &run_id).diff, Some(summary(2, 9, 1)));
}

/// A run stored before checkpoints carried their cumulative change reads
/// as it always did: the latest stage diff.
#[test]
fn checkpoints_without_a_cumulative_change_fall_back_to_the_latest_stage_diff() {
    let (mut state, run_id) = projection();
    state.checkpoints.extend([
        checkpoint(1, "implement", Some(summary(2, 9, 1)), None),
        checkpoint(2, "fixup", Some(summary(1, 2, 2)), None),
        checkpoint(3, "verify", None, None),
    ]);

    assert_eq!(build_summary(&state, &run_id).diff, Some(summary(1, 2, 2)));
}

/// A stored checkpoint from before the field existed decodes without it.
#[test]
fn a_stored_checkpoint_without_the_field_decodes() {
    let stored = serde_json::json!({
        "seq": 4,
        "checkpoint": {
            "timestamp": "2026-12-20T12:00:04Z",
            "current_node": "implement",
            "git_commit_sha": "sha4",
        },
        "diff": { "summary": { "files_changed": 1, "additions": 3, "deletions": 0 } },
    });
    let record: CheckpointRecord =
        serde_json::from_value(stored).expect("an old checkpoint decodes");
    assert_eq!(record.cumulative_diff_summary, None);
    assert_eq!(record.diff.summary, Some(summary(1, 3, 0)));
}

/// No checkpoint and no conclusion: no change to show.
#[test]
fn a_run_without_checkpoints_has_no_change() {
    let (state, run_id) = projection();
    assert_eq!(build_summary(&state, &run_id).diff, None);
}
