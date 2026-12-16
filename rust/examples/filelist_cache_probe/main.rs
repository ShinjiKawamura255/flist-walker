//! Local, disposable FileList load-to-ranked-results experiment.
#[cfg(target_os = "macos")]
mod cache;
#[cfg(target_os = "macos")]
mod codec;
#[cfg(target_os = "macos")]
mod experiment;
#[cfg(target_os = "macos")]
mod filter;

#[cfg(target_os = "macos")]
fn main() -> anyhow::Result<()> {
    experiment::run()
}

#[cfg(not(target_os = "macos"))]
fn main() {
    eprintln!("This experiment requires macOS libcompression.");
    std::process::exit(1);
}
