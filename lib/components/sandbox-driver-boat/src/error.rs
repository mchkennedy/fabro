//! Mapping Boat's answers onto the driver's error vocabulary.

use sandbox_driver::{AuthError, Error, ProviderError, ProviderKind, ResourceKind, TransportError};

use crate::client::BoatError;

pub(crate) const KIND: &str = "boat";

pub(crate) fn provider_kind() -> ProviderKind {
    ProviderKind::try_new(KIND).expect("\"boat\" is a valid provider kind")
}

/// Maps a failed Boat request. Boat's own message is kept: it is what tells
/// an operator which plan or limit refused the request.
pub(crate) fn boat_error(error: &BoatError) -> Error {
    match error {
        BoatError::Transport { context, message } => {
            Error::Transport(TransportError::new(format!("{context}: {message}")))
        }
        BoatError::Api {
            status: 401,
            message,
            ..
        } => Error::Auth(AuthError::new(provider_kind(), message.clone())),
        BoatError::Api {
            status: 429,
            retry_after,
            ..
        } if error.start_is_retryable() => Error::RateLimited {
            retry_after: *retry_after,
        },
        BoatError::Api {
            status,
            code,
            message,
            cause,
            ..
        } => {
            let mut provider = ProviderError::new(provider_kind(), message.clone());
            provider.code = Some(code.clone());
            provider.retryable = error.start_is_retryable();
            provider.detail = Some(serde_json::json!({
                "status": status,
                "cause": cause,
            }));
            Error::Provider(provider)
        }
    }
}

/// Maps a failed request about one sandbox, turning a 404 into `NotFound`.
pub(crate) fn sandbox_error(id: &str, error: &BoatError) -> Error {
    if error.is_not_found() {
        return Error::NotFound {
            resource: ResourceKind::Sandbox,
            id:       id.to_owned(),
        };
    }
    boat_error(error)
}

pub(crate) fn provider_failure(message: impl Into<String>) -> Error {
    Error::Provider(ProviderError::new(provider_kind(), message))
}
