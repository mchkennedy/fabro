//! Release tracks: a line of releases with its own tags and versions.

use chrono::{DateTime, Days, NaiveDate, NaiveTime, Utc};
use croner::Cron;
use fabro_automation::parse_schedule_expression;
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
/// The workflow the sdlc pack ships for rolling a release back.
pub const ROLLBACK_WORKFLOW: &str = "rollback";

const MAX_NAME_CHARS: usize = 100;
const MAX_SUFFIX_CHARS: usize = 20;
/// GitHub's own limit for the name of an environment.
const MAX_DEPLOY_TARGET_CHARS: usize = 255;

/// Who cuts a planned release on its date.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Default,
    Serialize,
    Deserialize,
    strum::Display,
    strum::EnumString,
    strum::IntoStaticStr,
)]
#[serde(rename_all = "snake_case")]
#[strum(serialize_all = "snake_case")]
pub enum TrackCut {
    /// The server does.
    #[default]
    Automatic,
    /// The server says that the release is due, and a person does.
    Ask,
}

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
    /// A cron expression in UTC that dates the next planned release when one
    /// is published.
    pub cadence:        Option<String>,
    pub cut:            TrackCut,
    /// The track whose published releases are this one's candidates. A
    /// release of this track is cut from the commit of one of them, and from
    /// the branch only when a person says so.
    pub promotes_from:  Option<ReleaseTrackId>,
    /// The GitHub environment the track deploys to. A release of the track is
    /// deployed while it is what runs there.
    pub deploy_target:  Option<String>,
    pub created_at:     DateTime<Utc>,
    pub updated_at:     DateTime<Utc>,
}

/// The body of a track create.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseTrackDraft {
    /// Defaults to the suffix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id:             Option<String>,
    pub name:           String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suffix:         Option<String>,
    /// Defaults to `v`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag_prefix:     Option<String>,
    #[serde(default)]
    pub version_scheme: ReleaseVersionScheme,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch:         Option<String>,
    /// Defaults to `release`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow:       Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cadence:        Option<String>,
    #[serde(default)]
    pub cut:            TrackCut,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub promotes_from:  Option<ReleaseTrackId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deploy_target:  Option<String>,
    /// Whether it takes over as the default track.
    #[serde(default)]
    pub is_default:     bool,
}

/// The body of a track replace. The suffix cannot change. The optional
/// fields that are left out stay as they are, so that a caller that does not
/// know them does not clear them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReleaseTrackReplace {
    pub name:           String,
    pub tag_prefix:     String,
    pub version_scheme: ReleaseVersionScheme,
    /// An integration branch, or null for the project's default branch.
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub branch:         Option<Option<String>>,
    pub workflow:       String,
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub cadence:        Option<Option<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut:            Option<TrackCut>,
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub promotes_from:  Option<Option<ReleaseTrackId>>,
    #[serde(
        default,
        deserialize_with = "crate::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub deploy_target:  Option<Option<String>>,
    /// True makes the track the default one, in place of the one that is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_default:     Option<bool>,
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
    cadence:        Option<&'a str>,
    cut:            TrackCut,
    promotes_from:  Option<&'a ReleaseTrackId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deploy_target:  Option<&'a str>,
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
            cadence: None,
            cut: TrackCut::Automatic,
            promotes_from: None,
            deploy_target: None,
            created_at: now,
            updated_at: now,
        };
        track.revision = track.content_revision()?;
        Ok(track)
    }

    /// The track `draft` describes, validated. Whether it is the default one
    /// is for the store to settle.
    pub(crate) fn drafted(
        project_id: ProjectId,
        draft: ReleaseTrackDraft,
        now: DateTime<Utc>,
    ) -> Result<Self, ReleaseStoreError> {
        let suffix = draft.suffix.filter(|suffix| !suffix.is_empty());
        if let Some(suffix) = &suffix {
            if suffix.len() > MAX_SUFFIX_CHARS
                || !suffix.bytes().all(|byte| byte.is_ascii_lowercase())
            {
                return Err(ReleaseValidationError::InvalidSuffix {
                    value: suffix.clone(),
                    max:   MAX_SUFFIX_CHARS,
                }
                .into());
            }
        }
        let id = draft
            .id
            .as_ref()
            .or(suffix.as_ref())
            .ok_or(ReleaseValidationError::MissingTrackId)?
            .parse()?;
        Self {
            id,
            is_default: false,
            suffix,
            ..Self::default_for(project_id, now)?
        }
        .replaced(
            ReleaseTrackReplace {
                name:           draft.name,
                tag_prefix:     draft.tag_prefix.unwrap_or_else(|| "v".to_string()),
                version_scheme: draft.version_scheme,
                branch:         Some(draft.branch),
                workflow:       draft
                    .workflow
                    .unwrap_or_else(|| DEFAULT_RELEASE_WORKFLOW.to_string()),
                cadence:        Some(draft.cadence),
                cut:            Some(draft.cut),
                promotes_from:  Some(draft.promotes_from),
                deploy_target:  Some(draft.deploy_target),
                is_default:     None,
            },
            now,
        )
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
        let branch = match replace.branch {
            None => self.branch.clone(),
            Some(branch) => branch
                .map(|branch| branch.trim().to_string())
                .filter(|branch| !branch.is_empty()),
        };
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
        let cadence = match replace.cadence {
            None => self.cadence.clone(),
            Some(cadence) => valid_cadence(cadence)?,
        };
        let promotes_from = replace
            .promotes_from
            .unwrap_or_else(|| self.promotes_from.clone());
        if promotes_from.as_ref() == Some(&self.id) {
            return Err(ReleaseValidationError::InvalidPromotesFrom {
                track: self.id.clone(),
            }
            .into());
        }
        let deploy_target = match replace.deploy_target {
            None => self.deploy_target.clone(),
            Some(target) => valid_deploy_target(target)?,
        };
        if self.is_default && replace.is_default == Some(false) {
            return Err(ReleaseValidationError::DefaultRequired.into());
        }
        let mut track = Self {
            name,
            is_default: replace.is_default.unwrap_or(self.is_default),
            cadence,
            cut: replace.cut.unwrap_or(self.cut),
            promotes_from,
            deploy_target,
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

    /// This track as the default one.
    pub(crate) fn promoted(&self, now: DateTime<Utc>) -> Result<Self, ReleaseStoreError> {
        self.with_default(true, now)
    }

    /// This track as one that is not the default any more.
    pub(crate) fn demoted(&self, now: DateTime<Utc>) -> Result<Self, ReleaseStoreError> {
        self.with_default(false, now)
    }

    fn with_default(
        &self,
        is_default: bool,
        now: DateTime<Utc>,
    ) -> Result<Self, ReleaseStoreError> {
        let mut track = Self {
            is_default,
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
            cadence:        self.cadence.as_deref(),
            cut:            self.cut,
            promotes_from:  self.promotes_from.as_ref(),
            deploy_target:  self.deploy_target.as_deref(),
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

    /// The next version of this track that is a prerelease of `base`, given
    /// the versions the track has.
    #[must_use]
    pub fn prerelease_of<'a>(
        &self,
        base: &ReleaseVersion,
        used: impl IntoIterator<Item = &'a ReleaseVersion>,
    ) -> ReleaseVersion {
        ReleaseVersion::prerelease_of(base, self.suffix.as_deref(), used)
    }

    /// The version a release of another track gets when it is promoted to this
    /// one: its base version, the version without its suffix. On a track that
    /// has a suffix itself, it is the next prerelease of that.
    pub fn promoted_version<'a>(
        &self,
        candidate: &ReleaseVersion,
        used: impl IntoIterator<Item = &'a ReleaseVersion>,
    ) -> Result<ReleaseVersion, ReleaseValidationError> {
        if self.suffix.is_some() {
            return Ok(self.prerelease_of(candidate, used));
        }
        self.parse_version(candidate.base())
    }

    /// When a release planned for `date` is due. A date is a day in UTC, as
    /// an automation's schedule is. It is due when the day starts, or at the
    /// time the cadence names, on a day the cadence falls on.
    #[must_use]
    pub fn due_at(&self, date: NaiveDate) -> DateTime<Utc> {
        let start = date.and_time(NaiveTime::MIN).and_utc();
        self.occurrence(start, true)
            .filter(|at| at.date_naive() == date)
            .unwrap_or(start)
    }

    /// The date the cadence gives the release after one that was planned for
    /// `target` and is out at `now`.
    #[must_use]
    pub fn next_date(&self, target: Option<NaiveDate>, now: DateTime<Utc>) -> Option<NaiveDate> {
        let day_after = target
            .and_then(|date| date.checked_add_days(Days::new(1)))
            .map(|date| date.and_time(NaiveTime::MIN).and_utc())
            .filter(|start| *start > now);
        let next = match day_after {
            Some(start) => self.occurrence(start, true),
            None => self.occurrence(now, false),
        };
        next.map(|at| at.date_naive())
    }

    /// The first time the cadence falls on after `after`. A cadence that can
    /// not be read or never comes has none; one is read when it is written.
    fn occurrence(&self, after: DateTime<Utc>, inclusive: bool) -> Option<DateTime<Utc>> {
        parse_cadence(self.cadence.as_deref()?)
            .ok()?
            .find_next_occurrence(&after, inclusive)
            .ok()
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

fn parse_cadence(expression: &str) -> Result<Cron, ReleaseValidationError> {
    parse_schedule_expression(expression).map_err(|source| ReleaseValidationError::InvalidCadence {
        value:  expression.to_string(),
        source: Box::new(source),
    })
}

/// The cadence, or `None` when it is blank. It is a schedule of the same form
/// as an automation's.
fn valid_cadence(cadence: Option<String>) -> Result<Option<String>, ReleaseValidationError> {
    let Some(cadence) = cadence
        .map(|cadence| cadence.trim().to_string())
        .filter(|cadence| !cadence.is_empty())
    else {
        return Ok(None);
    };
    parse_cadence(&cadence)?;
    Ok(Some(cadence))
}

/// The name of a GitHub environment, or `None` when it is blank.
fn valid_deploy_target(target: Option<String>) -> Result<Option<String>, ReleaseValidationError> {
    let target = target
        .map(|target| target.trim().to_string())
        .filter(|target| !target.is_empty());
    if let Some(target) = &target {
        if target.chars().count() > MAX_DEPLOY_TARGET_CHARS || target.chars().any(char::is_control)
        {
            return Err(ReleaseValidationError::InvalidDeployTarget {
                max: MAX_DEPLOY_TARGET_CHARS,
            });
        }
    }
    Ok(target)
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
    use chrono::{DateTime, NaiveDate, TimeZone as _, Utc};
    use fabro_project::ProjectId;

    use super::{
        ReleaseTrack, ReleaseTrackDraft, ReleaseTrackReplace, TagOwner, TrackCut, classify_tag,
    };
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
            name: "Production".to_string(),
            tag_prefix: "v".to_string(),
            version_scheme: ReleaseVersionScheme::Semver,
            branch: None,
            workflow: "release".to_string(),
            ..ReleaseTrackReplace::default()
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
    fn a_track_is_drafted_from_its_suffix() {
        let project = ProjectId::new("app").unwrap();
        let now = production().created_at;
        let draft = |suffix: Option<&str>| ReleaseTrackDraft {
            name: "Beta".to_string(),
            suffix: suffix.map(ToString::to_string),
            ..ReleaseTrackDraft::default()
        };
        let track = ReleaseTrack::drafted(project.clone(), draft(Some("beta")), now).unwrap();
        assert_eq!(track.id.as_str(), "beta");
        assert!(!track.is_default && track.is_prerelease());
        assert_eq!(track.cut, TrackCut::Automatic);
        assert_eq!(track.tag_prefix, "v");
        for bad in [None, Some("Beta"), Some("beta2"), Some("rc.1")] {
            assert!(
                ReleaseTrack::drafted(project.clone(), draft(bad), now).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn a_field_that_is_left_out_of_a_replace_stays() {
        let track = ReleaseTrack {
            cadence: Some("0 9 * * 4".to_string()),
            cut: TrackCut::Ask,
            promotes_from: Some("beta".parse().unwrap()),
            deploy_target: Some("production".to_string()),
            ..production()
        };
        let parse = |extra: &str| {
            serde_json::from_str::<ReleaseTrackReplace>(&format!(
                r#"{{"name":"P","tag_prefix":"v","version_scheme":"semver","workflow":"release"{extra}}}"#
            ))
            .unwrap()
        };
        let kept = track.replaced(parse(""), track.updated_at).unwrap();
        assert_eq!(kept.cadence, track.cadence);
        assert_eq!(kept.cut, TrackCut::Ask);
        assert_eq!(kept.promotes_from, track.promotes_from);
        assert_eq!(kept.deploy_target, track.deploy_target);
        let cleared = track
            .replaced(
                parse(
                    r#","cadence":null,"promotes_from":null,"deploy_target":" ","cut":"automatic""#,
                ),
                track.updated_at,
            )
            .unwrap();
        assert_eq!(cleared.cadence, None);
        assert_eq!(cleared.cut, TrackCut::Automatic);
        assert_eq!(cleared.promotes_from, None);
        assert_eq!(cleared.deploy_target, None);
        for bad in [
            r#","cadence":"whenever""#,
            r#","promotes_from":"production""#,
            r#","deploy_target":"a\nb""#,
            r#","is_default":false"#,
        ] {
            assert!(
                track.replaced(parse(bad), track.updated_at).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_promoted_release_has_the_base_version_of_its_candidate() {
        let candidate = beta().parse_version("1.4.0-beta.2").unwrap();
        assert_eq!(
            production()
                .promoted_version(&candidate, [])
                .unwrap()
                .to_string(),
            "1.4.0"
        );
        let rc = ReleaseTrack {
            id: "rc".parse().unwrap(),
            suffix: Some("rc".to_string()),
            ..beta()
        };
        let used = [rc.parse_version("1.4.0-rc.1").unwrap()];
        assert_eq!(
            rc.promoted_version(&candidate, &used).unwrap().to_string(),
            "1.4.0-rc.2"
        );
        // How it was written is kept, and a base that does not fit is refused.
        let calver = ReleaseTrack {
            version_scheme: ReleaseVersionScheme::Calver,
            ..beta()
        };
        let candidate = calver.parse_version("2026.04.1-beta.1").unwrap();
        assert_eq!(candidate.base(), "2026.04.1");
        assert!(production().promoted_version(&candidate, []).is_err());
    }

    #[test]
    fn a_date_is_due_when_its_day_starts_or_at_the_time_of_the_cadence() {
        let mut track = production();
        let date = |text: &str| text.parse::<NaiveDate>().unwrap();
        let due = |track: &ReleaseTrack, day: &str| track.due_at(date(day)).to_rfc3339();
        assert_eq!(due(&track, "2027-01-14"), "2027-01-14T00:00:00+00:00");
        assert_eq!(track.next_date(None, track.created_at), None);

        // Thursdays at 09:00.
        track.cadence = Some("0 9 * * 4".to_string());
        assert_eq!(due(&track, "2027-01-14"), "2027-01-14T09:00:00+00:00");
        assert_eq!(due(&track, "2027-01-15"), "2027-01-15T00:00:00+00:00");

        let at = |text: &str| text.parse::<DateTime<Utc>>().unwrap();
        let next = |target: Option<&str>, now: &str| {
            track
                .next_date(target.map(date), at(now))
                .unwrap()
                .to_string()
        };
        // Out early, on time, late, and without a date.
        assert_eq!(
            next(Some("2027-01-14"), "2027-01-13T12:00:00Z"),
            "2027-01-21"
        );
        assert_eq!(
            next(Some("2027-01-14"), "2027-01-14T10:00:00Z"),
            "2027-01-21"
        );
        assert_eq!(
            next(Some("2027-01-14"), "2027-01-22T10:00:00Z"),
            "2027-01-28"
        );
        assert_eq!(next(None, "2027-01-15T10:00:00Z"), "2027-01-21");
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
                branch: Some(Some("a..b".to_string())),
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
