use std::fmt;
use std::str::FromStr;

use fabro_project::ProjectId;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sha2::{Digest, Sha256};
use ulid::Ulid;

use crate::ReleaseValidationError;

/// A release's id: a lowercase ULID. It has no dot, so it is never a tag
/// that follows a track's convention.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReleaseId(String);

impl ReleaseId {
    #[must_use]
    pub fn generate() -> Self {
        Self(Ulid::new().to_string().to_ascii_lowercase())
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ReleaseId {
    type Err = ReleaseValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.bytes().all(|byte| !byte.is_ascii_uppercase()) && Ulid::from_string(value).is_ok()
        {
            Ok(Self(value.to_string()))
        } else {
            Err(ReleaseValidationError::InvalidReleaseId {
                value: value.to_string(),
            })
        }
    }
}

/// A track's slug, unique in its project: `[a-z0-9][a-z0-9-]{0,62}`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReleaseTrackId(String);

impl ReleaseTrackId {
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ReleaseTrackId {
    type Err = ReleaseValidationError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        // The same slug grammar as a project's.
        if ProjectId::new(value).is_ok() {
            Ok(Self(value.to_string()))
        } else {
            Err(ReleaseValidationError::InvalidTrackId {
                value: value.to_string(),
            })
        }
    }
}

/// The content hash of a track or a release: its ETag and the `If-Match`
/// value for optimistic concurrency.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ReleaseRevision(String);

impl ReleaseRevision {
    #[must_use]
    pub fn from_bytes(bytes: &[u8]) -> Self {
        Self(hex::encode(Sha256::digest(bytes)))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl FromStr for ReleaseRevision {
    type Err = ReleaseRevisionParseError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        if value.len() == 64
            && value
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        {
            Ok(Self(value.to_string()))
        } else {
            Err(ReleaseRevisionParseError(value.to_string()))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid release revision: {0:?}")]
pub struct ReleaseRevisionParseError(String);

macro_rules! string_newtype {
    ($name:ident) => {
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = String::deserialize(deserializer)?;
                value.parse().map_err(D::Error::custom)
            }
        }
    };
}

string_newtype!(ReleaseId);
string_newtype!(ReleaseTrackId);
string_newtype!(ReleaseRevision);

#[cfg(test)]
mod tests {
    use super::{ReleaseId, ReleaseRevision, ReleaseTrackId};

    #[test]
    fn a_generated_release_id_parses_and_a_tag_does_not() {
        let id = ReleaseId::generate();
        assert_eq!(id.to_string().parse::<ReleaseId>().unwrap(), id);
        assert!("v1.4.0".parse::<ReleaseId>().is_err());
        assert!("01JNQVR7M0EJ5GKAT2SC4ERS1Z".parse::<ReleaseId>().is_err());
    }

    #[test]
    fn track_ids_are_slugs_and_revisions_are_sha256_hex() {
        assert!("production".parse::<ReleaseTrackId>().is_ok());
        assert!("Beta".parse::<ReleaseTrackId>().is_err());
        assert!("".parse::<ReleaseTrackId>().is_err());
        let revision = ReleaseRevision::from_bytes(b"hello");
        assert!(revision.to_string().parse::<ReleaseRevision>().is_ok());
        assert!("ABC".parse::<ReleaseRevision>().is_err());
    }
}
