//! Boat's four machine sizes. Boat has no custom sizes: a request for CPU,
//! memory or disk is met with the smallest size that covers it.

use sandbox_driver::{Error, Resources, Result};
use serde::Serialize;

use crate::client::Limits;

/// One Boat machine size.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct MachineSize {
    /// The name Boat's API uses (`type`).
    pub name:      &'static str,
    pub label:     &'static str,
    pub cpu:       u32,
    pub memory_gb: u64,
    pub disk_gb:   u64,
    /// The rate at which the size consumes machine time, as an exact
    /// fraction of the `default` rate: 1/2, 1, 2 and 50/9.
    pub rate:      (u64, u64),
}

pub const SIZES: [MachineSize; 4] = [
    MachineSize {
        name:      "small",
        label:     "Small",
        cpu:       2,
        memory_gb: 4,
        disk_gb:   51,
        rate:      (1, 2),
    },
    MachineSize {
        name:      "default",
        label:     "Default",
        cpu:       4,
        memory_gb: 8,
        disk_gb:   51,
        rate:      (1, 1),
    },
    MachineSize {
        name:      "large",
        label:     "Large",
        cpu:       8,
        memory_gb: 16,
        disk_gb:   111,
        rate:      (2, 1),
    },
    MachineSize {
        name:      "xlarge",
        label:     "Extra large",
        cpu:       16,
        memory_gb: 32,
        disk_gb:   251,
        rate:      (50, 9),
    },
];

pub const DEFAULT_SIZE: &str = "default";

pub fn size(name: &str) -> Option<&'static MachineSize> {
    SIZES.iter().find(|size| size.name == name)
}

impl MachineSize {
    /// The hourly price in micro-dollars, given the account's price of an
    /// hour on a `default` machine (`overagePrices.vmHourDollars`). The rate
    /// is applied as an exact fraction: `xlarge` at $0.036 is exactly
    /// $0.200000, where a multiplier of 5.556 would not be.
    pub fn hourly_usd_micros(&self, default_hour_dollars: f64) -> u64 {
        let (numerator, denominator) = self.rate;
        let micros = default_hour_dollars * 1_000_000.0 * numerator as f64 / denominator as f64;
        if micros.is_finite() && micros > 0.0 {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "a positive, finite price in micro-dollars fits in u64"
            )]
            let rounded = micros.round() as u64;
            rounded
        } else {
            0
        }
    }

    fn covers(&self, resources: &Resources) -> bool {
        resources.cpu_cores.is_none_or(|cpu| cpu <= self.cpu)
            && resources
                .memory_mb
                .is_none_or(|memory| memory <= self.memory_gb * 1024)
    }
}

/// Which size a request gets, and why.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SizeChoice {
    pub size:   &'static MachineSize,
    /// True when the size was picked from CPU and memory, not named.
    pub fitted: bool,
}

/// Picks the size for a sandbox: the named one when there is a name, else
/// the smallest that covers `resources`, else `default`. A disk larger than
/// the size's is refused, as are GPUs (Boat has none).
pub fn choose_size(named: Option<&str>, resources: &Resources) -> Result<SizeChoice> {
    if resources.gpus.is_some_and(|gpus| gpus > 0) {
        return Err(Error::invalid_spec(
            "resources.gpus",
            "Boat machines have no GPU",
        ));
    }
    let choice = match named {
        Some(name) => SizeChoice {
            size:   size(name).ok_or_else(|| {
                Error::invalid_spec(
                    "type",
                    format!("Boat has no size {name:?}; use small, default, large or xlarge"),
                )
            })?,
            fitted: false,
        },
        None if resources.cpu_cores.is_none() && resources.memory_mb.is_none() => SizeChoice {
            size:   size(DEFAULT_SIZE).expect("the default size is in the table"),
            fitted: false,
        },
        None => SizeChoice {
            size:   SIZES.iter().find(|size| size.covers(resources)).ok_or_else(|| {
                Error::invalid_spec(
                    "resources",
                    "no Boat size has that much CPU or memory (the largest, xlarge, has 16 vCPU \
                     and 32 GB)",
                )
            })?,
            fitted: true,
        },
    };
    if let Some(disk) = resources.disk_mb {
        if disk > choice.size.disk_gb * 1024 {
            return Err(Error::invalid_spec(
                "resources.disk",
                format!(
                    "Boat's {} size has {} GB of disk; ask for a larger size",
                    choice.size.name, choice.size.disk_gb
                ),
            ));
        }
    }
    Ok(choice)
}

/// A size as an account sees it: its shape, its price and whether the
/// account may start it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SizeOffer {
    pub name:              String,
    pub label:             String,
    pub cpu:               u32,
    pub memory_gb:         u64,
    pub disk_gb:           u64,
    pub hourly_usd_micros: Option<u64>,
    pub available:         bool,
    pub reason:            Option<String>,
}

/// Every size with its price and availability from `GET /limits`.
pub fn size_offers(limits: &Limits) -> Vec<SizeOffer> {
    let hour = limits
        .overage_prices
        .as_ref()
        .and_then(|prices| prices.vm_hour_dollars);
    SIZES
        .iter()
        .map(|size| {
            let availability = limits.machine_type(size.name);
            SizeOffer {
                name:              size.name.to_owned(),
                label:             size.label.to_owned(),
                cpu:               size.cpu,
                memory_gb:         size.memory_gb,
                disk_gb:           size.disk_gb,
                hourly_usd_micros: hour.map(|hour| size.hourly_usd_micros(hour)),
                // A size Boat does not list is assumed startable; Boat says
                // why when it is not.
                available:         availability.is_none_or(|machine| machine.available),
                reason:            availability.and_then(|machine| machine.reason.clone()),
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{MachineTypeAvailability, OveragePrices};

    fn resources(cpu: Option<u32>, memory_mb: Option<u64>, disk_mb: Option<u64>) -> Resources {
        let mut resources = Resources::default();
        resources.cpu_cores = cpu;
        resources.memory_mb = memory_mb;
        resources.disk_mb = disk_mb;
        resources
    }

    #[test]
    fn prices_use_the_exact_rate() {
        let xlarge = size("xlarge").expect("xlarge");
        assert_eq!(xlarge.hourly_usd_micros(0.036), 200_000);
        assert_eq!(
            size("small").expect("small").hourly_usd_micros(0.036),
            18_000
        );
        assert_eq!(
            size("default").expect("default").hourly_usd_micros(0.036),
            36_000
        );
        assert_eq!(
            size("large").expect("large").hourly_usd_micros(0.036),
            72_000
        );
    }

    #[test]
    fn smallest_covering_size_is_chosen() {
        let choice = choose_size(None, &resources(Some(6), None, None)).expect("fits");
        assert_eq!(choice.size.name, "large");
        assert!(choice.fitted);
        let choice = choose_size(None, &resources(None, Some(4096), None)).expect("fits");
        assert_eq!(choice.size.name, "small");
        let choice = choose_size(None, &Resources::default()).expect("default");
        assert_eq!(choice.size.name, "default");
        assert!(!choice.fitted);
        assert!(choose_size(None, &resources(Some(64), None, None)).is_err());
    }

    #[test]
    fn named_sizes_are_checked_and_disk_is_bounded() {
        assert_eq!(
            choose_size(Some("xlarge"), &Resources::default())
                .expect("named")
                .size
                .name,
            "xlarge"
        );
        assert!(choose_size(Some("huge"), &Resources::default()).is_err());
        assert!(choose_size(Some("default"), &resources(None, None, Some(60 * 1024))).is_err());
        assert!(choose_size(Some("large"), &resources(None, None, Some(60 * 1024))).is_ok());
    }

    #[test]
    fn offers_carry_boats_reason() {
        let limits = Limits {
            overage_prices: Some(OveragePrices {
                vm_hour_dollars: Some(0.036),
            }),
            machine_types: vec![MachineTypeAvailability {
                machine_type: "large".to_owned(),
                available:    false,
                reason:       Some("needs the $100/month plan or higher".to_owned()),
            }],
            ..Limits::default()
        };
        let offers = size_offers(&limits);
        let large = offers
            .iter()
            .find(|offer| offer.name == "large")
            .expect("large");
        assert!(!large.available);
        assert_eq!(
            large.reason.as_deref(),
            Some("needs the $100/month plan or higher")
        );
        let xlarge = offers
            .iter()
            .find(|offer| offer.name == "xlarge")
            .expect("xlarge");
        assert_eq!(xlarge.hourly_usd_micros, Some(200_000));
    }
}
