use crate::utils::err_from_event;
use web_sys::{
    js_sys::Error as JsError,
    wasm_bindgen::{JsCast, JsValue},
    DomException,
};

/// Type alias for convenience
pub type Result<T, E> = std::result::Result<T, Error<E>>;

/// Error type for all errors from this crate
///
/// The `E` generic argument is used for user-defined error types, eg. when
/// the user provides a callback.
#[derive(Clone, Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error<E> {
    /// Not running in a browser window
    #[error("Not running in a browser window")]
    NotInBrowser,

    /// IndexedDB is disabled
    #[error("IndexedDB is disabled")]
    IndexedDbDisabled,

    /// Operation is not supported by the browser
    #[error("Operation is not supported by the browser")]
    OperationNotSupported,

    /// Operation is not allowed by the user agent
    #[error("Operation is not allowed by the user agent")]
    OperationNotAllowed,

    /// Provided key is not valid
    #[error("Provided key is not valid")]
    InvalidKey,

    /// Version must not be zero
    #[error("Version must not be zero")]
    VersionMustNotBeZero,

    /// Requested version is older than existing version
    #[error("Requested version is older than existing version")]
    VersionTooOld,

    /// The requested function cannot be called from this context
    #[error("The requested function cannot be called from this context")]
    InvalidCall,

    /// The provided arguments are invalid
    #[error("The provided arguments are invalid")]
    InvalidArgument,

    /// Cannot create something that already exists
    #[error("Cannot create something that already exists")]
    AlreadyExists,

    /// Cannot change something that does not exists
    #[error("Cannot change something that does not exists")]
    DoesNotExist,

    /// Database is closed
    #[error("Database is closed")]
    DatabaseIsClosed,

    /// Object store was removed
    #[error("Object store was removed")]
    ObjectStoreWasRemoved,

    /// Transaction is read-only
    #[error("Transaction is read-only")]
    ReadOnly,

    /// Unable to clone
    #[error("Unable to clone")]
    FailedClone,

    /// Invalid range
    #[error("Invalid range")]
    InvalidRange,

    /// Cursor finished its range
    #[error("Cursor finished its range")]
    CursorCompleted,

    /// The browser failed the operation without giving a more specific reason
    #[error("Operation failed for an unknown reason")]
    Unknown,

    /// Operation is not allowed in the current state of the object it was called on
    #[error("Operation is not allowed in the current state")]
    InvalidState,

    /// Transaction is not active, eg. because it already finished
    #[error("Transaction is inactive")]
    TransactionInactive,

    /// Transaction was aborted before the operation completed
    #[error("Transaction was aborted")]
    TransactionAborted,

    /// Storage quota was exceeded
    #[error("Storage quota was exceeded")]
    QuotaExceeded,

    /// Error with no dedicated variant, as named and described by the browser
    #[error("{name}: {message}")]
    Other {
        /// Name of the error, eg. the name of the `DOMException`
        name: String,
        /// Message of the error
        message: String,
    },

    /// User-provided error to pass through `indexed-db` code
    #[error(transparent)]
    User(#[from] E),
}

impl<Err> Error<Err> {
    pub(crate) fn from_dom_exception(err: DomException) -> Error<Err> {
        match &err.name() as &str {
            "NotSupportedError" => crate::Error::OperationNotSupported,
            "NotAllowedError" => crate::Error::OperationNotAllowed,
            "VersionError" => crate::Error::VersionTooOld,
            "UnknownError" => crate::Error::Unknown,
            "InvalidStateError" => crate::Error::InvalidState,
            "TransactionInactiveError" => crate::Error::TransactionInactive,
            "AbortError" => crate::Error::TransactionAborted,
            "QuotaExceededError" => crate::Error::QuotaExceeded,
            name => crate::Error::Other {
                name: name.to_owned(),
                message: err.message(),
            },
        }
    }

    pub(crate) fn from_js_value(v: JsValue) -> Error<Err> {
        match v.dyn_into::<DomException>() {
            Ok(err) => Error::from_dom_exception(err),
            Err(v) => match v.dyn_into::<JsError>() {
                Ok(err) => crate::Error::Other {
                    name: err.name().into(),
                    message: err.message().into(),
                },
                Err(v) => crate::Error::Other {
                    name: String::from("Error"),
                    message: format!("{v:?}"),
                },
            },
        }
    }

    pub(crate) fn from_js_event(evt: web_sys::Event) -> Error<Err> {
        Error::from_js_value(err_from_event(evt))
    }
}

pub(crate) fn name(v: &JsValue) -> Option<String> {
    v.dyn_ref::<web_sys::DomException>().map(|v| v.name())
}

#[cfg(test)]
mod tests {
    use super::Error;
    use crate::utils::{
        map_add_err, map_clear_err, map_count_err, map_cursor_advance_err,
        map_cursor_advance_until_err, map_cursor_advance_until_primary_key_err,
        map_cursor_delete_err, map_cursor_update_err, map_delete_err, map_get_err,
        map_open_cursor_err,
    };
    use wasm_bindgen_test::{wasm_bindgen_test, wasm_bindgen_test_configure};
    use web_sys::{js_sys::TypeError, wasm_bindgen::JsValue, DomException, Event};

    wasm_bindgen_test_configure!(run_in_browser);

    fn dom_exception(name: &str) -> JsValue {
        DomException::new_with_message_and_name("Raised by the test", name)
            .unwrap()
            .into()
    }

    #[wasm_bindgen_test]
    fn dom_exceptions_map_to_their_variants() {
        let map = |name| Error::<()>::from_js_value(dom_exception(name));
        assert!(matches!(
            map("NotSupportedError"),
            Error::OperationNotSupported
        ));
        assert!(matches!(map("NotAllowedError"), Error::OperationNotAllowed));
        assert!(matches!(map("VersionError"), Error::VersionTooOld));
        assert!(matches!(map("UnknownError"), Error::Unknown));
        assert!(matches!(map("InvalidStateError"), Error::InvalidState));
        assert!(matches!(
            map("TransactionInactiveError"),
            Error::TransactionInactive
        ));
        assert!(matches!(map("AbortError"), Error::TransactionAborted));
        assert!(matches!(map("QuotaExceededError"), Error::QuotaExceeded));
    }

    #[wasm_bindgen_test]
    fn other_dom_exceptions_keep_their_name_and_message() {
        let err = Error::<()>::from_js_value(dom_exception("SecurityError"));
        assert!(
            matches!(&err, Error::Other { name, message } if name == "SecurityError" && message == "Raised by the test"),
            "{err:?}"
        );
    }

    #[wasm_bindgen_test]
    fn values_that_are_not_dom_exceptions_map_to_other() {
        let err = Error::<()>::from_js_value(TypeError::new("Not a key").into());
        assert!(
            matches!(&err, Error::Other { name, message } if name == "TypeError" && message == "Not a key"),
            "{err:?}"
        );

        let err = Error::<()>::from_js_value(JsValue::UNDEFINED);
        assert!(
            matches!(&err, Error::Other { name, .. } if name == "Error"),
            "{err:?}"
        );
    }

    #[wasm_bindgen_test]
    fn events_without_a_dom_exception_map_to_other() {
        let err = Error::<()>::from_js_event(Event::new("error").unwrap());
        assert!(
            matches!(&err, Error::Other { name, message } if name == "Error" && message == "The request failed without a DOMException"),
            "{err:?}"
        );
    }

    #[wasm_bindgen_test]
    fn requests_on_an_inactive_transaction_map_to_transaction_inactive() {
        let maps: [fn(JsValue) -> Error<()>; 11] = [
            map_add_err,
            map_clear_err,
            map_count_err,
            map_delete_err,
            map_get_err,
            map_open_cursor_err,
            map_cursor_advance_err,
            map_cursor_advance_until_err,
            map_cursor_advance_until_primary_key_err,
            map_cursor_delete_err,
            map_cursor_update_err,
        ];
        for map in maps {
            let err = map(dom_exception("TransactionInactiveError"));
            assert!(matches!(err, Error::TransactionInactive), "{err:?}");
        }
    }

    #[wasm_bindgen_test]
    fn request_errors_without_a_dedicated_mapping_use_the_generic_one() {
        let err = map_get_err::<()>(dom_exception("UnknownError"));
        assert!(matches!(err, Error::Unknown), "{err:?}");

        let err = map_add_err::<()>(dom_exception("QuotaExceededError"));
        assert!(matches!(err, Error::QuotaExceeded), "{err:?}");

        let err = map_delete_err::<()>(dom_exception("AbortError"));
        assert!(matches!(err, Error::TransactionAborted), "{err:?}");
    }
}
