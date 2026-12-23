//! Boat's four machine sizes, as environment settings see them.
//!
//! The Boat driver (`sandbox-driver-boat`'s `sizes`) holds the same table
//! with prices; a test there keeps the two in step. Configuration cannot
//! depend on the driver, which brings an SSH stack with it.

use crate::settings::Size;
use crate::settings::run::EnvironmentResourcesSettings;

/// One Boat machine size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoatSize {
    /// The name Boat's API uses.
    pub name:      &'static str,
    pub label:     &'static str,
    pub cpu:       u32,
    pub memory_gb: u64,
    pub disk_gb:   u64,
}

pub const BOAT_SIZES: [BoatSize; 4] = [
    BoatSize {
        name:      "small",
        label:     "Small",
        cpu:       2,
        memory_gb: 4,
        disk_gb:   51,
    },
    BoatSize {
        name:      "default",
        label:     "Default",
        cpu:       4,
        memory_gb: 8,
        disk_gb:   51,
    },
    BoatSize {
        name:      "large",
        label:     "Large",
        cpu:       8,
        memory_gb: 16,
        disk_gb:   111,
    },
    BoatSize {
        name:      "xlarge",
        label:     "Extra large",
        cpu:       16,
        memory_gb: 32,
        disk_gb:   251,
    },
];

pub const DEFAULT_BOAT_SIZE: &str = "default";

#[must_use]
pub fn boat_size(name: &str) -> Option<&'static BoatSize> {
    BOAT_SIZES.iter().find(|size| size.name == name)
}

/// Which size an environment gets, and whether it was fitted from CPU and
/// memory rather than named (preflight says which size it picked).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BoatSizeChoice {
    pub size:   &'static BoatSize,
    pub fitted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BoatSizeError {
    #[error("Boat has no size {0:?}; use small, default, large or xlarge")]
    Unknown(String),
    #[error(
        "no Boat size has that much CPU or memory (the largest, xlarge, has 16 vCPU and 32 GB)"
    )]
    TooLarge,
    #[error("Boat's {size} size has {disk_gb} GB of disk; choose a larger size")]
    DiskTooLarge { size: &'static str, disk_gb: u64 },
}

impl BoatSizeError {
    /// The settings field the error is about, under `resources`.
    #[must_use]
    pub fn field(&self) -> &'static str {
        match self {
            Self::Unknown(_) => "size",
            Self::TooLarge => "cpu",
            Self::DiskTooLarge { .. } => "disk",
        }
    }
}

impl BoatSize {
    fn covers(&self, cpu: Option<i32>, memory: Option<Size>) -> bool {
        cpu.is_none_or(|cpu| u32::try_from(cpu).is_ok_and(|cpu| cpu <= self.cpu))
            && memory.is_none_or(|memory| memory.as_bytes() <= gigabytes(self.memory_gb))
    }
}

/// A size's memory and disk are read as binary gigabytes, as the driver
/// reads them, so `8GB` and `8GiB` both fit a `default` machine.
fn gigabytes(gb: u64) -> u64 {
    gb.saturating_mul(1 << 30)
}

/// Picks the size for an environment's resources: the named one when there
/// is a name, else the smallest that covers `cpu` and `memory`, else
/// `default`. A disk larger than the size's is refused.
pub fn choose_boat_size(
    resources: &EnvironmentResourcesSettings,
) -> Result<BoatSizeChoice, BoatSizeError> {
    let choice = match resources.size.as_deref() {
        Some(name) => BoatSizeChoice {
            size:   boat_size(name).ok_or_else(|| BoatSizeError::Unknown(name.to_string()))?,
            fitted: false,
        },
        None if resources.cpu.is_none() && resources.memory.is_none() => BoatSizeChoice {
            size:   boat_size(DEFAULT_BOAT_SIZE).expect("the default size is in the table"),
            fitted: false,
        },
        None => BoatSizeChoice {
            size:   BOAT_SIZES
                .iter()
                .find(|size| size.covers(resources.cpu, resources.memory))
                .ok_or(BoatSizeError::TooLarge)?,
            fitted: true,
        },
    };
    if let Some(disk) = resources.disk {
        if disk.as_bytes() > gigabytes(choice.size.disk_gb) {
            return Err(BoatSizeError::DiskTooLarge {
                size:    choice.size.name,
                disk_gb: choice.size.disk_gb,
            });
        }
    }
    Ok(choice)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resources(
        size: Option<&str>,
        cpu: Option<i32>,
        memory_gb: Option<u64>,
        disk_gb: Option<u64>,
    ) -> EnvironmentResourcesSettings {
        EnvironmentResourcesSettings {
            cpu,
            memory: memory_gb.map(Size::from_gigabytes),
            disk: disk_gb.map(Size::from_gigabytes),
            size: size.map(str::to_string),
        }
    }

    #[test]
    fn each_named_size_is_chosen() {
        for size in BOAT_SIZES {
            let choice = choose_boat_size(&resources(Some(size.name), None, None, None)).unwrap();
            assert_eq!(choice.size.name, size.name);
            assert!(!choice.fitted);
        }
    }

    #[test]
    fn nothing_set_is_default() {
        let choice = choose_boat_size(&resources(None, None, None, None)).unwrap();
        assert_eq!(choice.size.name, "default");
        assert!(!choice.fitted);
    }

    #[test]
    fn six_cpus_fit_large() {
        let choice = choose_boat_size(&resources(None, Some(6), None, None)).unwrap();
        assert_eq!(choice.size.name, "large");
        assert!(choice.fitted);
        let choice = choose_boat_size(&resources(None, None, Some(4), None)).unwrap();
        assert_eq!(choice.size.name, "small");
    }

    #[test]
    fn refusals() {
        assert_eq!(
            choose_boat_size(&resources(Some("huge"), None, None, None)),
            Err(BoatSizeError::Unknown("huge".to_string()))
        );
        assert_eq!(
            choose_boat_size(&resources(None, Some(32), None, None)),
            Err(BoatSizeError::TooLarge)
        );
        assert_eq!(
            choose_boat_size(&resources(Some("small"), None, None, Some(100))),
            Err(BoatSizeError::DiskTooLarge {
                size:    "small",
                disk_gb: 51,
            })
        );
        assert!(choose_boat_size(&resources(Some("large"), None, None, Some(100))).is_ok());
    }
}
