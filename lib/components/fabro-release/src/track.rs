//! Release tracks: a line of releases with its own tags and versions.

use chrono::{DateTime, NaiveDate, Utc};
use fabro_project::{ProjectId, is_valid_workflow_slug};
use fabro_types::{is_valid_git_branch_name, is_valid_git_tag_name};
use serde::{Deserialize, Serialize};

use crate::{
    ReleaseRevision, ReleaseStoreError, ReleaseTrackId, ReleaseValidationError, ReleaseVersion,
    ReleaseVersionScheme,
};

/// The track every project starts with.
pub const DEFAULT_TRACK_ID: &str = "production";
/// The workflow the sdlc pack ships for cutting a release.
pub const DEFAULT_RELEASE_WORKFLOW: &str = "release";

const MAX_NAME_CHARS: usize = 100;

/// A line of releases for a project. Its tags are `{tag_prefix}{version}`,
/// or `{tag_prefix}{version}-{suffix}.{n}` when it has a suffix.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseTrack {
    pub id:             ReleaseTrackId,
    pub revision:       ReleaseRevision,
    pub project_id:     ProjectId,
    pub name:           String,
    pub is_default:     bool,
    pub tag_prefix:     String,
    pub suffix:         Option<String>,
    pub version_scheme: ReleaseVersionScheme,
    /// Where releases are cut from; `None` for the project's default branch.
    pub branch:         Option<String>,
    pub workflow:       String,
    pub created_at:     DateTime<Utc>,
    pub updated_at:     DateTime<Utc>,
}

/// The body of a track replace. The suffix cannot change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseTrackReplace {
    pub name:           String,
    pub tag_prefix:     String,
    pub version_scheme: ReleaseVersionScheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch:         Option<String>,
    pub workflow:       String,
}

/// The editable fields hashed into the revision.
#[derive(Serialize)]
struct RevisionContent<'a> {
    id:             &'a ReleaseTrackId,
    name:           &'a str,
    is_default:     bool,
    tag_prefix:     &'a str,
    suffix:         Option<&'a str>,
    version_scheme: ReleaseVersionScheme,
    branch:         Option<&'a str>,
    workflow:       &'a str,
}

impl ReleaseTrack {
    /// The track a project starts with: `production`, with `v1.4.0` tags cut
    /// from the default branch by the `release` workflow.
    pub(crate) fn default_for(
        project_id: ProjectId,
        now: DateTime<Utc>,
    ) -> Result<Self, ReleaseStoreError> {
        let mut track = Self {
            id: DEFAULT_TRACK_ID.parse()?,
            revision: ReleaseRevision::from_bytes(b""),
            project_id,
            name: "Production".to_string(),
            is_default: true,
            tag_prefix: "v".to_string(),
            suffix: None,
            version_scheme: ReleaseVersionScheme::Semver,
            branch: None,
            workflow: DEFAULT_RELEASE_WORKFLOW.to_string(),
            created_at: now,
            updated_at: now,
        };
        track.revision = track.content_revision()?;
        Ok(track)
    }

    /// This track with `replace` applied and validated.
    pub(crate) fn replaced(
        &self,
        replace: ReleaseTrackReplace,
        now: DateTime<Utc>,
    ) -> Result<Self, ReleaseStoreError> {
        let name = replace.name.trim().to_string();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS {
            return Err(ReleaseValidationError::InvalidTrackName {
                max: MAX_NAME_CHARS,
            }
            .into());
        }
        // A prefix that ends in a digit would run into the version.
        if replace
            .tag_prefix
            .ends_with(|last: char| last.is_ascii_digit())
            || !is_valid_git_tag_name(&format!("{}1.0.0", replace.tag_prefix))
        {
            return Err(ReleaseValidationError::InvalidTagPrefix {
                value: replace.tag_prefix,
            }
            .into());
        }
        let branch = replace
            .branch
            .map(|branch| branch.trim().to_string())
            .filter(|branch| !branch.is_empty());
        if let Some(branch) = &branch {
            if !is_valid_git_branch_name(branch) {
                return Err(ReleaseValidationError::InvalidBranch {
                    value: branch.clone(),
                }
                .into());
            }
        }
        if !is_valid_workflow_slug(&replace.workflow) {
            return Err(ReleaseValidationError::InvalidWorkflow {
                value: replace.workflow,
            }
            .into());
        }
        let mut track = Self {
            name,
            tag_prefix: replace.tag_prefix,
            version_scheme: replace.version_scheme,
            branch,
            workflow: replace.workflow,
            updated_at: now,
            ..self.clone()
        };
        track.revision = track.content_revision()?;
        Ok(track)
    }

    fn content_revision(&self) -> Result<ReleaseRevision, ReleaseStoreError> {
        let bytes = serde_json::to_vec(&RevisionContent {
            id:             &self.id,
            name:           &self.name,
            is_default:     self.is_default,
            tag_prefix:     &self.tag_prefix,
            suffix:         self.suffix.as_deref(),
            version_scheme: self.version_scheme,
            branch:         self.branch.as_deref(),
            workflow:       &self.workflow,
        })
        .map_err(|source| ReleaseStoreError::Serialize { source })?;
        Ok(ReleaseRevision::from_bytes(&bytes))
    }

    /// The branch releases are cut from in a project with this default
    /// branch.
    #[must_use]
    pub fn branch_or<'a>(&'a self, default_branch: &'a str) -> &'a str {
        self.branch.as_deref().unwrap_or(default_branch)
    }

    /// Whether the track's releases are GitHub prereleases.
    #[must_use]
    pub fn is_prerelease(&self) -> bool {
        self.suffix.is_some()
    }

    /// Parse a version of this track, written without the tag prefix.
    pub fn parse_version(&self, text: &str) -> Result<ReleaseVersion, ReleaseValidationError> {
        let text = text.trim();
        self.version(text)
            .ok_or_else(|| ReleaseValidationError::InvalidVersion {
                value:   text.to_string(),
                track:   self.id.clone(),
                example: self.example_version(),
            })
    }

    /// The version `tag` names, when it follows this track's convention.
    #[must_use]
    pub fn version_of_tag(&self, tag: &str) -> Option<ReleaseVersion> {
        self.version(tag.strip_prefix(&self.tag_prefix)?)
    }

    fn version(&self, text: &str) -> Option<ReleaseVersion> {
        ReleaseVersion::parse(text, self.version_scheme, self.suffix.as_deref())
    }

    /// The tag of a version of this track.
    #[must_use]
    pub fn tag_of(&self, version: &str) -> String {
        format!("{}{version}", self.tag_prefix)
    }

    /// The version to suggest after `last`, the track's newest release.
    #[must_use]
    pub fn next_version(&self, last: Option<&ReleaseVersion>, today: NaiveDate) -> ReleaseVersion {
        ReleaseVersion::next(last, self.version_scheme, self.suffix.as_deref(), today)
    }

    fn example_version(&self) -> String {
        let base = match self.version_scheme {
            ReleaseVersionScheme::Semver => "1.4.0",
            ReleaseVersionScheme::Calver => "2026.12.0",
        };
        match &self.suffix {
            Some(suffix) => format!("{base}-{suffix}.1"),
            None => base.to_string(),
        }
    }
}

/// A tag that follows no track's convention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UntrackedTag {
    pub name:   String,
    pub commit: String,
}

/// Whose tag a tag is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TagOwner<'a> {
    Track(&'a ReleaseTrack, ReleaseVersion),
    Untracked,
}

/// The track whose convention `tag` follows. Suffixes are unique in a
/// project, so at most one does when the tracks share a prefix; otherwise
/// the first in `tracks`.
#[must_use]
pub fn classify_tag<'a>(tracks: &'a [ReleaseTrack], tag: &str) -> TagOwner<'a> {
    tracks
        .iter()
        .find_map(|track| Some(TagOwner::Track(track, track.version_of_tag(tag)?)))
        .unwrap_or(TagOwner::Untracked)
}

#[cfg(test)]
mod tests {
    use chrono::{TimeZone as _, Utc};
    use fabro_project::ProjectId;

    use super::{ReleaseTrack, ReleaseTrackReplace, TagOwner, classify_tag};
    use crate::ReleaseVersionScheme;

    fn production() -> ReleaseTrack {
        let now = Utc.timestamp_millis_opt(1_766_000_000_000).unwrap();
        ReleaseTrack::default_for(ProjectId::new("app").unwrap(), now).unwrap()
    }

    fn beta() -> ReleaseTrack {
        ReleaseTrack {
            id: "beta".parse().unwrap(),
            is_default: false,
            suffix: Some("beta".to_string()),
            ..production()
        }
    }

    fn replace() -> ReleaseTrackReplace {
        ReleaseTrackReplace {
            name:           "Production".to_string(),
            tag_prefix:     "v".to_string(),
            version_scheme: ReleaseVersionScheme::Semver,
            branch:         None,
            workflow:       "release".to_string(),
        }
    }

    fn owner(tracks: &[ReleaseTrack], tag: &str) -> Option<(String, String)> {
        match classify_tag(tracks, tag) {
            TagOwner::Track(track, version) => Some((track.id.to_string(), version.to_string())),
            TagOwner::Untracked => None,
        }
    }

    #[test]
    fn a_tag_is_on_the_track_its_suffix_names() {
        let tracks = [production(), beta()];
        let on = |track: &str, version: &str| Some((track.to_string(), version.to_string()));
        assert_eq!(owner(&tracks, "v1.4.0"), on("production", "1.4.0"));
        assert_eq!(owner(&tracks, "v1.4.0-beta.2"), on("beta", "1.4.0-beta.2"));
        for tag in [
            "v1.4.0-nightly.7",
            "v1.4.0-beta",
            "1.4.0",
            "v1.4",
            "release-41",
            "vNext",
            "web/v1.4.0",
        ] {
            assert_eq!(owner(&tracks, tag), None, "{tag}");
        }
    }

    #[test]
    fn a_prerelease_tag_is_untracked_without_a_track_for_it() {
        assert_eq!(owner(&[production()], "v0.449.0-nightly.0"), None);
    }

    #[test]
    fn a_tag_is_the_prefix_and_the_version() {
        let mut track = production();
        track.tag_prefix = "web/v".to_string();
        assert_eq!(track.tag_of("1.4.0"), "web/v1.4.0");
        assert_eq!(
            track.version_of_tag("web/v1.4.0").unwrap().to_string(),
            "1.4.0"
        );
        assert!(track.version_of_tag("v1.4.0").is_none());
    }

    #[test]
    fn a_version_that_does_not_fit_says_what_would() {
        let err = beta().parse_version("1.4.0").unwrap_err();
        assert_eq!(
            err.to_string(),
            "version \"1.4.0\" does not fit the beta track; expected a version such as 1.4.0-beta.1"
        );
    }

    #[test]
    fn a_replace_is_validated_and_changes_the_revision() {
        let track = production();
        let unchanged = track.replaced(replace(), track.updated_at).unwrap();
        assert_eq!(unchanged.revision, track.revision);

        let changed = track
            .replaced(
                ReleaseTrackReplace {
                    tag_prefix: String::new(),
                    ..replace()
                },
                track.updated_at,
            )
            .unwrap();
        assert_ne!(changed.revision, track.revision);

        for prefix in ["v1", "a b", "-v", "../v", "refs/tags/v"] {
            let bad = ReleaseTrackReplace {
                tag_prefix: prefix.to_string(),
                ..replace()
            };
            assert!(track.replaced(bad, track.updated_at).is_err(), "{prefix}");
        }
        for bad in [
            ReleaseTrackReplace {
                name: "  ".to_string(),
                ..replace()
            },
            ReleaseTrackReplace {
                branch: Some("a..b".to_string()),
                ..replace()
            },
            ReleaseTrackReplace {
                workflow: "../release".to_string(),
                ..replace()
            },
        ] {
            assert!(track.replaced(bad, track.updated_at).is_err());
        }
    }
}
