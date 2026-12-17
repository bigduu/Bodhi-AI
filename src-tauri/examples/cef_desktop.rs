//! A real Tauri event loop and real CEF helpers, isolated from the user's data.
//! Build only with the debug fixture, see docs/development.md.
#[cfg(bodhi_cef_fixture)]
fn main() {
    bodhi_lib::cef_fixture::run();
}
#[cfg(not(bodhi_cef_fixture))]
fn main() {
    eprintln!("Build with the CEF test fixture enabled");
}
