//! Isolated FileList experiments. Never open the user's FileList or cache.
#[path = "../../src/indexer/filelist_cache/codec.rs"]
mod codec;
#[cfg(unix)]
mod delta;
mod fixture;
mod image;
#[path = "../../src/path_bitmap.rs"]
mod path_bitmap;
#[path = "../../src/indexer/filelist_cache/paths.rs"]
mod paths;

use std::{fs, path::PathBuf};

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> std::io::Result<Self> {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().canonicalize()?.join(format!(
            "filelist-next-{}-{}-{}",
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)?;
        }
        #[cfg(not(unix))]
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_dir_all(&self.0) {
            eprintln!("Could not remove {} ({error})", self.0.display());
        }
    }
}

fn main() -> anyhow::Result<()> {
    let scratch = Scratch::new()?;
    image::run(&scratch.0)?;
    #[cfg(unix)]
    delta::run(&scratch.0)?;
    Ok(())
}
