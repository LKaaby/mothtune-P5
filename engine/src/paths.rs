//! Path helpers shared by the engine.
use std::path::{Path, PathBuf};

/// Absolute, normalised path suitable for storing in the database and showing
/// in the UI. On Windows `std::fs::canonicalize` returns verbatim paths
/// (`\\?\C:\...`); those work for file access but show up verbatim in the UI,
/// are rejected by `shell.showItemInFolder`, and do not match the ordinary
/// paths produced by directory walking and file-system watchers.
pub fn canonicalize(p: &Path) -> PathBuf {
    let c = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
    strip_verbatim(&c)
}

/// Removes a Windows verbatim (`\\?\`) prefix from a path, keeping UNC paths
/// usable (`\\?\UNC\server\share` -> `\\server\share`).
pub fn strip_verbatim(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        let s = p.as_os_str().to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return PathBuf::from(format!(r"\\{rest}"));
        }
        if let Some(rest) = s.strip_prefix(r"\\?\") {
            return PathBuf::from(rest);
        }
    }
    p.to_path_buf()
}

/// String form of [`strip_verbatim`] for paths stored in the database.
pub fn clean_stored_path(s: &str) -> String {
    #[cfg(windows)]
    {
        strip_verbatim(Path::new(s)).to_string_lossy().into_owned()
    }
    #[cfg(not(windows))]
    {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn verbatim_prefixes_are_stripped() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\Music")), PathBuf::from(r"C:\Music"));
        assert_eq!(strip_verbatim(Path::new(r"\\?\UNC\server\share\Music")), PathBuf::from(r"\\server\share\Music"));
        assert_eq!(strip_verbatim(Path::new(r"C:\Music")), PathBuf::from(r"C:\Music"));
    }

    #[cfg(not(windows))]
    #[test]
    fn paths_are_unchanged() {
        assert_eq!(strip_verbatim(Path::new("/home/u/Music")), PathBuf::from("/home/u/Music"));
    }
}
