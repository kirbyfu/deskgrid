//! The DLL travels inside the exe. A loaded one can't be replaced, neither on disk nor in Explorer,
//! so every version gets a file name of its own.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Empty if the app was built without it, see `build.rs`.
static DLL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/deskgrid_tap.dll"));

/// Tells versions apart (FNV-1a).
pub fn version() -> String {
    let hash = DLL.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// Makes sure the file is there, and clears out those of other versions.
pub fn unpack(folder: &Path) -> io::Result<PathBuf> {
    if DLL.is_empty() {
        return Err(io::Error::other("this deskgrid.exe was built without it"));
    }
    fs::create_dir_all(folder)?;
    let path = folder.join(format!("deskgrid_tap-{}.dll", version()));
    for old in fs::read_dir(folder)?.flatten() {
        let name = old.file_name();
        if name.to_string_lossy().starts_with("deskgrid_tap-") && old.path() != path {
            // Fails while one is still loaded. Then it goes next time.
            let _ = fs::remove_file(old.path());
        }
    }
    if fs::read(&path).is_ok_and(|found| found == DLL) {
        return Ok(path);
    }
    let new = path.with_extension("new");
    fs::write(&new, DLL)?;
    fs::rename(&new, &path)?;
    Ok(path)
}
