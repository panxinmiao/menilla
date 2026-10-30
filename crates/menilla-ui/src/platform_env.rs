//! Native-only optional UI instrumentation has no process environment in a browser.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use std::env::var;
#[cfg(all(not(target_arch = "wasm32"), any(test, feature = "test-support")))]
pub(crate) use std::env::var_os;

#[cfg(target_arch = "wasm32")]
pub(crate) fn var(_key: &str) -> Result<String, std::env::VarError> {
    Err(std::env::VarError::NotPresent)
}

#[cfg(all(target_arch = "wasm32", any(test, feature = "test-support")))]
pub(crate) fn var_os(_key: &str) -> Option<std::ffi::OsString> {
    None
}
