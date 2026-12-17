//! Pre-launch installer for the split, already signed CEF macOS bundle.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod install;

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    install::run().await
}
#[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
fn main() {
    eprintln!("CEF split packages require Apple Silicon");
    std::process::exit(1);
}
