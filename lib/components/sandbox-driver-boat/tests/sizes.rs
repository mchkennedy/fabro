//! The driver's size table and the one environment settings validate
//! against (`fabro_types::boat_size`) must agree: configuration cannot
//! depend on the driver, so the table is kept twice.

use fabro_types::boat_size::{BOAT_SIZES, DEFAULT_BOAT_SIZE};
use sandbox_driver_boat::sizes::{DEFAULT_SIZE, SIZES};

#[test]
fn the_settings_table_matches_the_drivers() {
    assert_eq!(DEFAULT_SIZE, DEFAULT_BOAT_SIZE);
    assert_eq!(SIZES.len(), BOAT_SIZES.len());
    for (driver, settings) in SIZES.iter().zip(BOAT_SIZES.iter()) {
        assert_eq!(
            (
                driver.name,
                driver.label,
                driver.cpu,
                driver.memory_gb,
                driver.disk_gb
            ),
            (
                settings.name,
                settings.label,
                settings.cpu,
                settings.memory_gb,
                settings.disk_gb
            ),
        );
    }
}
