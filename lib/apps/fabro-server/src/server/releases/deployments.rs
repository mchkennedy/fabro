//! Where releases are deployed.
//!
//! Fabro does not deploy: it reads the deployments GitHub knows and ties each
//! to the release whose tag or commit it was made for. They are read with a
//! token of their own, so that credentials that may not read them cost the
//! releases nothing but their deployments, and are kept for a minute as the
//! rest is. A `deployment_status` webhook forgets them, and the round of
//! [`super::schedule`] reads them again for what it has to tell.

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use fabro_github::InstallationTokenRefused;
use fabro_github::deployments::{
    self as github_deployments, DeploymentApiError, DeploymentStatusState,
};
use fabro_release::{
    DeployedRevision, DeploymentMatch, DeploymentState, DeploymentsUnavailable,
    DeploymentsUnavailableCode, ObservedDeployment, ObservedState, ObservedStatus,
    PlacedDeployment, ReleaseDeployment, ReleaseDeployments, ReleaseReference, ReleaseTrack,
    is_same_target, place_deployments,
};
use serde_json::json;

use super::{Board, CachedReader, GitHubReader, RepositoryFacts, Timed, collect, key, notify};
use crate::server::AppState;

/// What GitHub said about a repository's deployments.
#[derive(Debug, Default)]
pub(super) struct DeploymentFacts {
    /// The deploy targets that were asked for by name.
    targets:     Vec<String>,
    placed:      Vec<PlacedDeployment>,
    truncated:   bool,
    /// Why the last read failed. `placed` is then what was known before.
    unavailable: Option<DeploymentsUnavailable>,
}

impl DeploymentFacts {
    pub(super) fn placed(&self) -> &[PlacedDeployment] {
        &self.placed
    }
}

/// The names of the tracks' deploy targets, each once.
pub(super) fn targets_of(tracks: &[ReleaseTrack]) -> Vec<String> {
    let mut targets = BTreeSet::new();
    for target in tracks
        .iter()
        .filter_map(|track| track.deploy_target.as_ref())
    {
        if !targets
            .iter()
            .any(|known: &String| is_same_target(known, target))
        {
            targets.insert(target.clone());
        }
    }
    targets.into_iter().collect()
}

impl GitHubReader {
    async fn deployments(
        &self,
        targets: &[String],
    ) -> Result<github_deployments::Deployments, DeploymentApiError> {
        let token = self
            .deploy_reads
            .get_or_try_init(|| self.token(json!({ "contents": "read", "deployments": "read" })))
            .await?;
        github_deployments::list_deployments_with_client(
            &self.client,
            self.host.base_url(),
            token,
            &self.owner,
            &self.repo,
            targets,
        )
        .await
    }
}

fn unavailable(err: &DeploymentApiError) -> DeploymentsUnavailable {
    let refused = match err {
        DeploymentApiError::Forbidden { .. } => true,
        // The token is asked for a repository that was read before, so it is
        // the permission that is missing.
        DeploymentApiError::Other(err) => err.is::<InstallationTokenRefused>(),
    };
    if refused {
        DeploymentsUnavailable {
            code:   DeploymentsUnavailableCode::MissingPermission,
            detail: "The server's GitHub credentials may not read deployments. Give the Fabro \
                     GitHub App the read permission for Deployments and accept it for the \
                     installation, or use a token that has it."
                .to_string(),
        }
    } else {
        DeploymentsUnavailable {
            code:   DeploymentsUnavailableCode::GithubError,
            detail: format!("GitHub's deployments could not be read: {err}"),
        }
    }
}

fn observed(deployment: github_deployments::Deployment) -> ObservedDeployment {
    ObservedDeployment {
        id:         deployment.id,
        target:     deployment.environment,
        tag:        deployment.tag,
        commit:     deployment.commit,
        created_at: deployment.created_at,
        statuses:   deployment
            .statuses
            .into_iter()
            .map(|status| ObservedStatus {
                state:   match status.state {
                    DeploymentStatusState::Success => ObservedState::Success,
                    DeploymentStatusState::Inactive => ObservedState::Inactive,
                    DeploymentStatusState::Failure | DeploymentStatusState::Error => {
                        ObservedState::Failure
                    }
                    DeploymentStatusState::Pending => ObservedState::Pending,
                },
                at:      status.created_at,
                url:     status.environment_url,
                log_url: status.log_url,
            })
            .collect(),
    }
}

impl CachedReader<'_> {
    /// The repository's deployments, read at most once a minute. A read that
    /// fails says why, and is not tried again for as long.
    pub(super) async fn deployments(
        &self,
        targets: Vec<String>,
        refresh: bool,
    ) -> Arc<DeploymentFacts> {
        let fresh = || {
            self.cache().with(self.repository(), |entry| {
                entry
                    .deployments
                    .as_ref()
                    .and_then(Timed::fresh)
                    .filter(|facts| facts.targets == targets)
            })
        };
        if let Some(facts) = fresh().filter(|_| !refresh) {
            return facts;
        }
        let lock = format!("{}#deployments", key(self.repository()));
        let _reading = self.cache().reads.lock(lock).await;
        if let Some(facts) = fresh().filter(|_| !refresh) {
            return facts;
        }
        let (generation, before) = self.cache().with(self.repository(), |entry| {
            (
                entry.deployment_generation,
                entry.deployments.as_ref().map(Timed::last),
            )
        });
        let facts = match self.github.deployments(&targets).await {
            Ok(read) => DeploymentFacts {
                targets,
                placed: place_deployments(read.deployments.into_iter().map(observed).collect()),
                truncated: read.truncated,
                unavailable: None,
            },
            Err(err) => {
                let unavailable = unavailable(&err);
                // The same trouble comes back every minute; it is said once.
                if before
                    .as_ref()
                    .and_then(|before| before.unavailable.as_ref())
                    != Some(&unavailable)
                {
                    tracing::warn!(
                        error = %collect(&err),
                        code = %unavailable.code,
                        repository = %self.repository(),
                        "Releases are served without their deployments"
                    );
                }
                DeploymentFacts {
                    targets,
                    placed: before
                        .as_ref()
                        .map(|before| before.placed.clone())
                        .unwrap_or_default(),
                    truncated: before.is_some_and(|before| before.truncated),
                    unavailable: Some(unavailable),
                }
            }
        };
        let facts = Arc::new(facts);
        self.cache().with(self.repository(), |entry| {
            if entry.deployment_generation == generation {
                entry.deployments = Some(Timed::new(Arc::clone(&facts)));
            }
        });
        facts
    }
}

/// The releases of each deployment, by its place in the facts.
pub(super) type DeploymentOwners = Vec<Vec<(String, DeploymentMatch)>>;

/// Tie each deployment to its releases: to the one whose tag it was made for,
/// else to those on its commit. Of several on one commit, as a beta and the
/// release it was promoted to are, it is the one whose track deploys there.
///
/// `track_of` gives the track of a tag that is a release's.
pub(super) fn owners<'t>(
    facts: &RepositoryFacts,
    deployments: &DeploymentFacts,
    track_of: impl Fn(&str) -> Option<&'t ReleaseTrack>,
) -> DeploymentOwners {
    if deployments.placed.is_empty() {
        return Vec::new();
    }
    let mut by_commit = HashMap::<&str, Vec<(&str, &ReleaseTrack)>>::new();
    for tag in &facts.tags.tags {
        if let Some(track) = track_of(&tag.name) {
            by_commit
                .entry(tag.commit.as_str())
                .or_default()
                .push((tag.name.as_str(), track));
        }
    }
    deployments
        .placed
        .iter()
        .map(|placed| {
            let on_commit = by_commit
                .get(placed.observed.commit.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default();
            if let Some((tag, _)) = on_commit
                .iter()
                .find(|(tag, _)| placed.observed.tag.as_deref() == Some(*tag))
            {
                return vec![((*tag).to_string(), DeploymentMatch::Tag)];
            }
            let deploys_there = |track: &ReleaseTrack| {
                track
                    .deploy_target
                    .as_ref()
                    .is_some_and(|target| is_same_target(target, &placed.observed.target))
            };
            let any = on_commit.iter().any(|(_, track)| deploys_there(track));
            on_commit
                .iter()
                .filter(|(_, track)| !any || deploys_there(track))
                .map(|(tag, _)| ((*tag).to_string(), DeploymentMatch::Commit))
                .collect()
        })
        .collect()
}

impl Board<'_> {
    /// The release `tag` is, whether Fabro has a record of it or not. `None`
    /// for a tag that is no release's, and for one that is not on GitHub.
    pub(super) fn reference(&self, tag: &str) -> Option<ReleaseReference> {
        if !self.tag_exists(tag) {
            return None;
        }
        let record = self
            .records
            .iter()
            .find(|record| self.tag_of(record).is_ok_and(|of| of == tag));
        if let Some(record) = record {
            return Some(ReleaseReference {
                id:       record.id.to_string(),
                track_id: record.track_id.clone(),
                version:  record.version.clone(),
                tag:      tag.to_string(),
            });
        }
        let (track, version) = self.owner_of_tag(tag)?;
        Some(ReleaseReference {
            id:       tag.to_string(),
            track_id: track.id.clone(),
            version:  version.to_string(),
            tag:      tag.to_string(),
        })
    }

    fn tags_at(&self, index: usize) -> &[(String, DeploymentMatch)] {
        self.deployment_owners.get(index).map_or(&[], Vec::as_slice)
    }

    /// The release that was deployed at `index`: the first, of several.
    pub(super) fn release_at(&self, index: usize) -> Option<ReleaseReference> {
        let (tag, _) = self.tags_at(index).first()?;
        self.reference(tag)
    }

    fn revision_at(&self, index: usize) -> Option<DeployedRevision> {
        let placed = &self.deployments.placed[index];
        Some(DeployedRevision {
            commit:      placed.observed.commit.clone(),
            release:     self.release_at(index),
            deployed_at: placed.deployed_at?,
        })
    }

    /// Whether the release `tag` is what runs on the deploy target of `track`.
    pub(super) fn is_deployed(&self, track: &ReleaseTrack, tag: &str) -> bool {
        let Some(target) = &track.deploy_target else {
            return false;
        };
        self.deployments
            .placed
            .iter()
            .enumerate()
            .any(|(index, placed)| {
                placed.state == DeploymentState::Current
                    && is_same_target(&placed.observed.target, target)
                    && self.tags_at(index).iter().any(|(of, _)| of == tag)
            })
    }

    /// Every deployment of the release `tag`, newest first.
    pub(super) fn deployment_history(&self, tag: &str) -> ReleaseDeployments {
        let data = self
            .deployments
            .placed
            .iter()
            .enumerate()
            .filter_map(|(index, placed)| {
                let (_, matched_by) = self.tags_at(index).iter().find(|(of, _)| of == tag)?;
                Some(ReleaseDeployment {
                    id:          placed.observed.id,
                    target:      placed.observed.target.clone(),
                    state:       placed.state,
                    matched_by:  *matched_by,
                    commit:      placed.observed.commit.clone(),
                    created_at:  placed.observed.created_at,
                    deployed_at: placed.deployed_at,
                    ended_at:    placed.ended_at,
                    replaced:    placed.replaced.and_then(|index| self.revision_at(index)),
                    replaced_by: placed.replaced_by.and_then(|index| self.revision_at(index)),
                    url:         placed.url.clone(),
                    log_url:     placed.log_url.clone(),
                })
            })
            .collect();
        ReleaseDeployments {
            unavailable: self.deployments.unavailable.clone(),
            truncated: self.deployments.truncated,
            data,
        }
    }

    /// Where the release `tag` is or was: for each target the deployment that
    /// runs there, else the last that did, else the last one.
    pub(super) fn deployments_of(&self, tag: &str) -> ReleaseDeployments {
        let history = self.deployment_history(tag);
        let mut last = Vec::<ReleaseDeployment>::new();
        let rank = |deployment: &ReleaseDeployment| {
            (
                deployment.state == DeploymentState::Current,
                deployment.deployed_at,
            )
        };
        for deployment in history.data {
            match last
                .iter_mut()
                .find(|known| is_same_target(&known.target, &deployment.target))
            {
                Some(known) if rank(&deployment) > rank(known) => *known = deployment,
                Some(_) => {}
                None => last.push(deployment),
            }
        }
        ReleaseDeployments {
            data: last,
            ..history
        }
    }

    /// The tags that ran on `track`'s deploy target before the release `tag`
    /// did, the last one first.
    pub(super) fn ran_before(&self, track: &ReleaseTrack, tag: &str) -> Vec<String> {
        let Some(target) = &track.deploy_target else {
            return Vec::new();
        };
        let mut at = self
            .deployments
            .placed
            .iter()
            .enumerate()
            .filter(|(index, placed)| {
                placed.deployed_at.is_some()
                    && is_same_target(&placed.observed.target, target)
                    && self.tags_at(*index).iter().any(|(of, _)| of == tag)
            })
            .max_by_key(|(_, placed)| placed.deployed_at)
            .and_then(|(_, placed)| placed.replaced);
        let mut before = Vec::new();
        while let Some(index) = at {
            before.extend(self.tags_at(index).iter().map(|(tag, _)| tag.clone()));
            at = self.deployments.placed[index].replaced;
        }
        before
    }
}

/// GitHub reported a deployment of `repository`: read them again when they are
/// asked for next, and have the next round look at the project.
pub(in crate::server) async fn look_after_deployment(state: &AppState, repository: &str) {
    state.releases.forget_deployments(repository);
    match state.project_store().get_by_repository(repository).await {
        Ok(Some(project)) => notify::look_for_news(state, &project.id),
        Ok(None) => {}
        Err(err) => {
            tracing::error!(error = %collect(&err), "Looking up the project of a deployment failed");
        }
    }
}
