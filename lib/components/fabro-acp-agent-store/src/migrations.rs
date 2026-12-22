//! The startup migrations of the data this crate owns, in order.

#[path = "../migrations/2026122201_shared_credentials_to_slots.rs"]
mod shared_credentials_to_slots;

pub use shared_credentials_to_slots::{
    REMOVAL_DEADLINE as SHARED_CREDENTIALS_REMOVAL_DEADLINE, SharedCredentialsReport,
    move_shared_credentials_to_slots,
};
