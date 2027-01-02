//! The file of a database that the system keeps read-only, for the tests that open one.

use std::{
    fs::{self, OpenOptions, Permissions},
    path::{Path, PathBuf},
};

/// The file of a database, which the system keeps read-only for as long as this guard lives.
pub struct ReadOnlyFile {
    /// The path of the file.
    path:     PathBuf,
    /// The permissions of the file before it was made read-only, which the guard gives back.
    original: Permissions,
}

impl ReadOnlyFile {
    /// Makes the file at `path` read-only.
    pub fn new(path: &Path) -> Self {
        let original = fs::metadata(path).unwrap().permissions();

        let mut read_only = original.clone();
        read_only.set_readonly(true);
        fs::set_permissions(path, read_only).unwrap();

        Self {
            path: path.to_path_buf(),
            original,
        }
    }

    /// Whether the system refuses to let the process write the file, as it does unless the process is privileged.
    pub fn refuses_writes(&self) -> bool {
        OpenOptions::new().write(true).open(&self.path).is_err()
    }
}

impl Drop for ReadOnlyFile {
    fn drop(&mut self) {
        // Every system then lets the file be removed with its directory.
        let _ = fs::set_permissions(&self.path, self.original.clone());
    }
}
