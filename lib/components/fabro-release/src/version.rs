//! Versions: what they look like in each scheme, how they are ordered, and
//! which one comes next.

use std::cmp::Ordering;
use std::fmt;

use chrono::{Datelike as _, NaiveDate};
use serde::{Deserialize, Serialize};

/// How a track numbers its releases.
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
pub enum ReleaseVersionScheme {
    /// Three numbers without leading zeros: `1.4.0`.
    #[default]
    Semver,
    /// Three or four numbers that start with a date: `2026.12.0`. Leading
    /// zeros are allowed.
    Calver,
}

/// A version that fits a track: `1.4.0`, or `1.4.0-beta.2` on a track with a
/// suffix. It remembers how it was written.
///
/// Versions are ordered number by number from the left, then by the number
/// after the suffix, as numbers and not as text: `1.10.0` follows `1.9.0`.
/// Both schemes are ordered this way; a calendar version is built so that
/// its numbers grow with the date. A version with fewer numbers comes before
/// a longer one it is the start of. The suffix itself is not compared, since
/// a track has one suffix and versions are only compared within a track.
/// Two spellings of the same numbers (`2026.4.1`, `2026.04.1`) are ordered
/// as text, so that the order is total.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ReleaseVersion {
    numbers: Vec<u64>,
    /// The number after the suffix; `None` on a track without one.
    count:   Option<u64>,
    text:    String,
}

impl ReleaseVersion {
    /// Parse `text` as a version of a track with this scheme and suffix.
    pub(crate) fn parse(
        text: &str,
        scheme: ReleaseVersionScheme,
        suffix: Option<&str>,
    ) -> Option<Self> {
        let (base, count) = match suffix {
            None => (text, None),
            Some(suffix) => {
                let (base, rest) = text.split_once('-')?;
                let count = rest.strip_prefix(suffix)?.strip_prefix('.')?;
                (base, Some(parse_number(count, false)?))
            }
        };
        let numbers = base
            .split('.')
            .map(|number| parse_number(number, scheme == ReleaseVersionScheme::Calver))
            .collect::<Option<Vec<_>>>()?;
        let fits = match scheme {
            ReleaseVersionScheme::Semver => numbers.len() == 3,
            ReleaseVersionScheme::Calver => (3..=4).contains(&numbers.len()),
        };
        fits.then(|| Self {
            numbers,
            count,
            text: text.to_string(),
        })
    }

    fn from_numbers(numbers: Vec<u64>, suffix: Option<&str>, count: u64) -> Self {
        let mut text = numbers
            .iter()
            .map(u64::to_string)
            .collect::<Vec<_>>()
            .join(".");
        if let Some(suffix) = suffix {
            text = format!("{text}-{suffix}.{count}");
        }
        Self {
            numbers,
            count: suffix.map(|_| count),
            text,
        }
    }

    /// The version without its suffix, as it was written.
    #[must_use]
    pub fn base(&self) -> &str {
        self.text
            .split_once('-')
            .map_or(self.text.as_str(), |(base, _)| base)
    }

    /// Whether both have the same numbers before the suffix.
    #[must_use]
    pub fn same_base(&self, other: &Self) -> bool {
        self.numbers == other.numbers
    }

    /// The first prerelease of `base` that comes after every one in `used`.
    pub(crate) fn prerelease_of<'a>(
        base: &Self,
        suffix: Option<&str>,
        used: impl IntoIterator<Item = &'a Self>,
    ) -> Self {
        let last = used
            .into_iter()
            .filter(|version| version.same_base(base))
            .filter_map(|version| version.count)
            .max()
            .unwrap_or_default();
        Self::from_numbers(base.numbers.clone(), suffix, last.saturating_add(1))
    }

    /// The version to suggest after `last`, the newest one the track has:
    ///
    /// - on a track with a suffix, the same base version and the next number;
    /// - in `semver`, the next minor version, since most releases add something
    ///   and break nothing;
    /// - in `calver`, `{year}.{month}.{n}` for the month of `today`, counting
    ///   from 0.
    ///
    /// The first version is `0.1.0`, or the month's first. When the calendar
    /// does not give a later version than `last`, its last number is raised,
    /// so the suggestion always follows `last`.
    pub(crate) fn next(
        last: Option<&Self>,
        scheme: ReleaseVersionScheme,
        suffix: Option<&str>,
        today: NaiveDate,
    ) -> Self {
        if let (Some(last), Some(_)) = (last, suffix) {
            return Self::from_numbers(
                last.numbers.clone(),
                suffix,
                last.count.unwrap_or_default().saturating_add(1),
            );
        }
        let numbers = match (scheme, last) {
            (ReleaseVersionScheme::Semver, None) => vec![0, 1, 0],
            (ReleaseVersionScheme::Semver, Some(last)) => {
                vec![last.numbers[0], last.numbers[1].saturating_add(1), 0]
            }
            (ReleaseVersionScheme::Calver, last) => {
                let month = vec![
                    u64::from(today.year().unsigned_abs()),
                    u64::from(today.month()),
                    0,
                ];
                match last {
                    Some(last) if last.numbers >= month => {
                        let mut next = last.numbers.clone();
                        if let Some(number) = next.last_mut() {
                            *number = number.saturating_add(1);
                        }
                        next
                    }
                    _ => month,
                }
            }
        };
        Self::from_numbers(numbers, suffix, 1)
    }
}

/// A run of digits as a number; `None` for anything else, a number too large
/// to hold, or a leading zero where it is not allowed.
fn parse_number(text: &str, leading_zeros: bool) -> Option<u64> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let padded = text.len() > 1 && text.starts_with('0');
    if !digits || (padded && !leading_zeros) {
        return None;
    }
    text.parse().ok()
}

impl Ord for ReleaseVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numbers
            .cmp(&other.numbers)
            .then_with(|| self.count.cmp(&other.count))
            .then_with(|| self.text.cmp(&other.text))
    }
}

impl PartialOrd for ReleaseVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for ReleaseVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;

    use super::{ReleaseVersion, ReleaseVersionScheme};

    const SEMVER: ReleaseVersionScheme = ReleaseVersionScheme::Semver;
    const CALVER: ReleaseVersionScheme = ReleaseVersionScheme::Calver;

    fn parse(
        text: &str,
        scheme: ReleaseVersionScheme,
        suffix: Option<&str>,
    ) -> Option<ReleaseVersion> {
        ReleaseVersion::parse(text, scheme, suffix)
    }

    fn sorted(texts: &[&str], scheme: ReleaseVersionScheme, suffix: Option<&str>) -> Vec<String> {
        let mut versions = texts
            .iter()
            .map(|text| parse(text, scheme, suffix).unwrap_or_else(|| panic!("{text}")))
            .collect::<Vec<_>>();
        versions.sort();
        versions.iter().map(ToString::to_string).collect()
    }

    fn day(year: i32, month: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, 21).unwrap()
    }

    fn next(last: Option<&str>, scheme: ReleaseVersionScheme, suffix: Option<&str>) -> String {
        let last = last.map(|last| parse(last, scheme, suffix).unwrap());
        ReleaseVersion::next(last.as_ref(), scheme, suffix, day(2026, 12)).to_string()
    }

    #[test]
    fn semver_is_three_numbers_and_calver_three_or_four() {
        assert!(parse("1.4.0", SEMVER, None).is_some());
        for text in [
            "1.4",
            "1.4.0.1",
            "1.04.0",
            "v1.4.0",
            "1.4.0-beta.1",
            "1.4.x",
            "",
            "1..0",
            "99999999999999999999.0.0",
        ] {
            assert!(parse(text, SEMVER, None).is_none(), "{text}");
        }
        assert!(parse("2026.04.01", CALVER, None).is_some());
        assert!(parse("2026.12.21.2", CALVER, None).is_some());
        assert!(parse("2026.12", CALVER, None).is_none());
    }

    #[test]
    fn a_suffixed_version_needs_that_suffix_and_a_number() {
        assert!(parse("1.4.0-beta.2", SEMVER, Some("beta")).is_some());
        for text in [
            "1.4.0",
            "1.4.0-beta",
            "1.4.0-beta2",
            "1.4.0-rc.2",
            "1.4.0-beta.2.1",
            "1.4.0-beta.x",
        ] {
            assert!(parse(text, SEMVER, Some("beta")).is_none(), "{text}");
        }
    }

    #[test]
    fn versions_are_ordered_as_numbers() {
        assert_eq!(
            sorted(&["1.10.0", "1.9.3", "2.0.0", "1.9.12"], SEMVER, None),
            ["1.9.3", "1.9.12", "1.10.0", "2.0.0"]
        );
        assert_eq!(
            sorted(
                &[
                    "2026.10.0",
                    "2026.9.4",
                    "2025.12.30",
                    "2026.9.4.1",
                    "2026.09.4"
                ],
                CALVER,
                None
            ),
            [
                "2025.12.30",
                "2026.09.4",
                "2026.9.4",
                "2026.9.4.1",
                "2026.10.0"
            ]
        );
        assert_eq!(
            sorted(
                &["1.4.0-beta.10", "1.5.0-beta.1", "1.4.0-beta.9"],
                SEMVER,
                Some("beta")
            ),
            ["1.4.0-beta.9", "1.4.0-beta.10", "1.5.0-beta.1"]
        );
    }

    #[test]
    fn a_prerelease_is_the_next_one_of_its_base_version() {
        let base = parse("1.5.0", SEMVER, None).unwrap();
        let used = ["1.4.0-beta.9", "1.5.0-beta.1", "1.5.0-beta.3"]
            .map(|text| parse(text, SEMVER, Some("beta")).unwrap());
        let next = |used: &[ReleaseVersion]| {
            ReleaseVersion::prerelease_of(&base, Some("beta"), used).to_string()
        };
        assert_eq!(next(&used), "1.5.0-beta.4");
        assert_eq!(next(&used[..1]), "1.5.0-beta.1");
        assert!(used[1].same_base(&base) && !used[0].same_base(&base));
    }

    #[test]
    fn the_next_version_follows_the_scheme() {
        assert_eq!(next(None, SEMVER, None), "0.1.0");
        assert_eq!(next(Some("1.4.2"), SEMVER, None), "1.5.0");
        assert_eq!(next(None, SEMVER, Some("beta")), "0.1.0-beta.1");
        assert_eq!(
            next(Some("1.4.0-beta.2"), SEMVER, Some("beta")),
            "1.4.0-beta.3"
        );
        assert_eq!(next(None, CALVER, None), "2026.12.0");
        assert_eq!(next(Some("2026.11.4"), CALVER, None), "2026.12.0");
        assert_eq!(next(Some("2026.12.0"), CALVER, None), "2026.12.1");
        assert_eq!(next(Some("2027.1.3"), CALVER, None), "2027.1.4");
        assert_eq!(next(Some("2026.12.21.1"), CALVER, None), "2026.12.21.2");
    }
}
