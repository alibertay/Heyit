//! Optional PyO3 bindings. Build with the `python` feature via maturin; the
//! default CPU-only workspace build never requires Python or PyO3.

#[cfg(feature = "python")]
mod python;
