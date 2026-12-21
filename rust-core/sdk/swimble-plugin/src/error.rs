//! Error types for Swimble service calls and Mumble API calls.

use crate::sys;
use std::fmt;

/// A failed Swimble host or service call (`swimble_status_t`), or a missing
/// prerequisite on the plugin side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Error {
    /// `SWIMBLE_UNSUPPORTED`, or the host left the function pointer NULL.
    Unsupported,
    /// `SWIMBLE_DENIED`: the capability is not granted, or the user declined.
    Denied,
    /// `SWIMBLE_INVALID_ARG`: NULL, malformed, out of range or not valid JSON.
    InvalidArg,
    /// `SWIMBLE_DETACHED`: the plugin was disabled.
    Detached,
    /// `SWIMBLE_BUSY`: a queue is full; nothing was consumed, retry later.
    Busy,
    /// `SWIMBLE_NOT_FOUND`: service, connection, user, key or object missing.
    NotFound,
    /// `SWIMBLE_TIMEOUT`.
    Timeout,
    /// `SWIMBLE_RATE_LIMITED`.
    RateLimited,
    /// `SWIMBLE_TOO_LARGE`: a payload exceeds a documented limit.
    TooLarge,
    /// `SWIMBLE_INTERNAL`.
    Internal,
    /// A status this SDK does not know.
    Other(i32),
    /// The host returned text that is not valid UTF-8 / JSON.
    BadResponse,
}

/// Result of a Swimble service call.
pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Map a `swimble_status_t` to `Ok(())` or an error.
    pub fn check(status: sys::swimble_status_t) -> Result<()> {
        match status {
            sys::SWIMBLE_OK => Ok(()),
            s => Err(Error::from_status(s)),
        }
    }

    /// Map a non-OK `swimble_status_t` to an error.
    pub fn from_status(status: sys::swimble_status_t) -> Error {
        match status {
            sys::SWIMBLE_UNSUPPORTED => Error::Unsupported,
            sys::SWIMBLE_DENIED => Error::Denied,
            sys::SWIMBLE_INVALID_ARG => Error::InvalidArg,
            sys::SWIMBLE_DETACHED => Error::Detached,
            sys::SWIMBLE_BUSY => Error::Busy,
            sys::SWIMBLE_NOT_FOUND => Error::NotFound,
            sys::SWIMBLE_TIMEOUT => Error::Timeout,
            sys::SWIMBLE_RATE_LIMITED => Error::RateLimited,
            sys::SWIMBLE_TOO_LARGE => Error::TooLarge,
            sys::SWIMBLE_INTERNAL => Error::Internal,
            other => Error::Other(other),
        }
    }

    /// The `swimble_status_t` value of this error.
    pub fn status(self) -> sys::swimble_status_t {
        match self {
            Error::Unsupported => sys::SWIMBLE_UNSUPPORTED,
            Error::Denied => sys::SWIMBLE_DENIED,
            Error::InvalidArg | Error::BadResponse => sys::SWIMBLE_INVALID_ARG,
            Error::Detached => sys::SWIMBLE_DETACHED,
            Error::Busy => sys::SWIMBLE_BUSY,
            Error::NotFound => sys::SWIMBLE_NOT_FOUND,
            Error::Timeout => sys::SWIMBLE_TIMEOUT,
            Error::RateLimited => sys::SWIMBLE_RATE_LIMITED,
            Error::TooLarge => sys::SWIMBLE_TOO_LARGE,
            Error::Internal => sys::SWIMBLE_INTERNAL,
            Error::Other(s) => s,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match self {
            Error::Unsupported => "unsupported by this host",
            Error::Denied => "capability not granted",
            Error::InvalidArg => "invalid argument",
            Error::Detached => "plugin detached",
            Error::Busy => "busy, retry later",
            Error::NotFound => "not found",
            Error::Timeout => "timed out",
            Error::RateLimited => "rate limited",
            Error::TooLarge => "too large",
            Error::Internal => "internal host error",
            Error::BadResponse => "malformed host response",
            Error::Other(s) => return write!(f, "swimble status {s}"),
        };
        f.write_str(s)
    }
}

impl std::error::Error for Error {}

/// A Mumble API error code (`mumble_error_t`, see `sys::ErrorCode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MumbleError(pub i32);

impl MumbleError {
    /// `MUMBLE_EC_GENERIC_ERROR`.
    pub const GENERIC: MumbleError = MumbleError(sys::ErrorCode::GENERIC_ERROR);
    /// `MUMBLE_EC_INTERNAL_ERROR`.
    pub const INTERNAL: MumbleError = MumbleError(sys::ErrorCode::INTERNAL_ERROR);
    /// `MUMBLE_EC_CONNECTION_NOT_FOUND`.
    pub const CONNECTION_NOT_FOUND: MumbleError = MumbleError(sys::ErrorCode::CONNECTION_NOT_FOUND);
    /// `MUMBLE_EC_NO_ACTIVE_CONNECTION`.
    pub const NO_ACTIVE_CONNECTION: MumbleError = MumbleError(sys::ErrorCode::NO_ACTIVE_CONNECTION);
    /// `MUMBLE_EC_USER_NOT_FOUND`.
    pub const USER_NOT_FOUND: MumbleError = MumbleError(sys::ErrorCode::USER_NOT_FOUND);
    /// `MUMBLE_EC_CHANNEL_NOT_FOUND`.
    pub const CHANNEL_NOT_FOUND: MumbleError = MumbleError(sys::ErrorCode::CHANNEL_NOT_FOUND);

    /// Map a `mumble_error_t` to `Ok(())` or an error.
    pub fn check(code: sys::mumble_error_t) -> std::result::Result<(), MumbleError> {
        if code == sys::ErrorCode::OK {
            Ok(())
        } else {
            Err(MumbleError(code))
        }
    }
}

impl fmt::Display for MumbleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Mumble error code {}", self.0)
    }
}

impl std::error::Error for MumbleError {}
