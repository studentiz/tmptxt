//! User-data directory draft persistence (never uses the install directory).

use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use directories::ProjectDirs;

pub struct Storage {
    pub draft_path: PathBuf,
}

/// Restricts `path` to the current user (dir: 700, file: 600).  On non-Unix
/// platforms there is no POSIX mode, so this is a no-op (Windows uses ACLs).
#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}
#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> std::io::Result<()> {
    Ok(())
}

impl Storage {
    /// Resolves `tmptxt` data dir and ensures it exists (owner-only).
    pub fn new() -> Result<Self, String> {
        let dirs = ProjectDirs::from("org", "tmptxt", "tmptxt")
            .ok_or_else(|| "could not resolve user data directory".to_string())?;
        let data_dir = dirs.data_dir().to_path_buf();
        fs::create_dir_all(&data_dir).map_err(|e| {
            format!(
                "could not create data directory {}: {e}",
                data_dir.display()
            )
        })?;
        // The draft may hold secrets; keep the data dir and any existing draft
        // readable only by the current user on Unix (700 / 600).
        set_mode(&data_dir, 0o700).map_err(|e| {
            format!(
                "could not restrict data directory {}: {e}",
                data_dir.display()
            )
        })?;
        let draft_path = data_dir.join("default.txt");
        if draft_path.exists() {
            set_mode(&draft_path, 0o600).map_err(|e| {
                format!("could not restrict draft {}: {e}", draft_path.display())
            })?;
        }
        Ok(Self { draft_path })
    }

    /// Loads the default draft. Missing file yields empty content.
    pub fn load_draft(&self) -> Result<String, String> {
        if !self.draft_path.exists() {
            return Ok(String::new());
        }
        let mut f = fs::File::open(&self.draft_path)
            .map_err(|e| format!("open {}: {e}", self.draft_path.display()))?;
        let mut buf = String::new();
        f.read_to_string(&mut buf)
            .map_err(|e| format!("read {}: {e}", self.draft_path.display()))?;
        Ok(buf)
    }

    /// Atomically writes the default draft (best-effort crash safety).
    pub fn save_draft(&self, content: &str) -> Result<(), String> {
        self.atomic_write(&self.draft_path, content, true)
    }

    /// Exports content to a user-chosen path (does not change the default draft file).
    pub fn save_as(&self, path: &Path, content: &str) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() && !parent.exists() {
                return Err(format!("directory does not exist: {}", parent.display()));
            }
        }
        self.atomic_write(path, content, false)
    }

    fn atomic_write(&self, path: &Path, content: &str, private: bool) -> Result<(), String> {
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(p) = parent {
            fs::create_dir_all(p).map_err(|e| format!("create {}: {e}", p.display()))?;
        }

        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if private {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }

        // The PID distinguishes the temporary name from a .tmp target.
        // Exclusive creation protects existing siblings, including stale
        // files from a previous use of the same PID.
        let pid = std::process::id();
        for attempt in 0..64 {
            let tmp = if attempt == 0 {
                path.with_extension(format!("tmp.{pid}"))
            } else {
                path.with_extension(format!("tmp.{pid}.{attempt}"))
            };
            let mut file = match opts.open(&tmp) {
                Ok(f) => f,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => {
                    return Err(format!(
                        "could not write temporary file {}: {e}",
                        tmp.display()
                    ))
                }
            };

            let written = (|| -> std::io::Result<()> {
                if private {
                    // Apply the requested owner permissions before publishing,
                    // even if a restrictive umask removed one at creation.
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        file.set_permissions(fs::Permissions::from_mode(0o600))?;
                    }
                }
                file.write_all(content.as_bytes())?;
                file.sync_all()
            })();
            drop(file);
            // Only replace the destination once the new file is ready.
            // Never unlink the old draft first, even on a failed rename.
            if let Err(e) = written.and_then(|_| fs::rename(&tmp, path)) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("could not save {}: {e}", path.display()));
            }
            return Ok(());
        }
        Err(format!("no free temporary file for {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dir(case: &str) -> PathBuf {
        let name = format!("tmptxt-test-{case}-{}", std::process::id());
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn tmp_export_preserves_existing_siblings() {
        let dir = test_dir("export");
        let target = dir.join("notes.tmp");
        let sibling = target.with_extension(format!("tmp.{}", std::process::id()));
        let storage = Storage {
            draft_path: dir.join("default.txt"),
        };
        fs::write(&target, "old export").unwrap();
        fs::write(&sibling, "unrelated").unwrap();
        storage.save_as(&target, "replacement").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "replacement");
        assert_eq!(fs::read_to_string(&sibling).unwrap(), "unrelated");
        assert!(!storage.draft_path.exists());
        fs::remove_file(target).unwrap();
        fs::remove_file(sibling).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn exhausted_temporary_names_leave_the_draft_intact() {
        let dir = test_dir("full");
        let storage = Storage {
            draft_path: dir.join("default.txt"),
        };
        fs::write(&storage.draft_path, "original").unwrap();
        let pid = std::process::id();
        let occupied = std::iter::once(dir.join(format!("default.tmp.{pid}")))
            .chain((1..64).map(|i| dir.join(format!("default.tmp.{pid}.{i}"))))
            .collect::<Vec<_>>();
        for path in &occupied {
            fs::write(path, "occupied").unwrap();
        }
        assert!(storage.save_draft("new").is_err());
        assert_eq!(storage.load_draft().unwrap(), "original");
        for path in occupied {
            assert_eq!(fs::read_to_string(&path).unwrap(), "occupied");
            fs::remove_file(path).unwrap();
        }
        fs::remove_file(storage.draft_path).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn failed_replacement_cleans_up_its_temporary_file() {
        let dir = test_dir("cleanup");
        let target = dir.join("existing.tmp");
        fs::create_dir(&target).unwrap();
        let storage = Storage {
            draft_path: dir.join("default.txt"),
        };
        assert!(storage.save_as(&target, "draft").is_err());
        assert!(target.is_dir());
        fs::remove_dir(target).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn private_draft_replacement_keeps_owner_only_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = test_dir("private");
        let storage = Storage {
            draft_path: dir.join("default.txt"),
        };
        storage.save_draft("first").unwrap();
        storage.save_draft("second").unwrap();
        assert_eq!(storage.load_draft().unwrap(), "second");
        let mode = fs::metadata(&storage.draft_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        fs::remove_file(storage.draft_path).unwrap();
        fs::remove_dir(dir).unwrap();
    }
}
