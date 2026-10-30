//! Optional native instrumentation has no process environment in a browser.
#[cfg(not(target_arch = "wasm32"))]
#[allow(unused_imports)]
pub(crate) use std::env::{var, var_os};

#[cfg(target_arch = "wasm32")]
pub(crate) fn var(_key: &str) -> Result<String, std::env::VarError> {
    Err(std::env::VarError::NotPresent)
}

#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
pub(crate) fn var_os(_key: &str) -> Option<std::ffi::OsString> {
    None
}
