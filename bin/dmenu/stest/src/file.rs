use std::fmt::{self, Display, Formatter};
use std::fs::{self, DirEntry, Metadata};
use std::io;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::str::FromStr;
use std::time::SystemTime;

/// Wraps a [PathBuf] for use in stest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    path_buf: PathBuf,
}

impl File {
    pub fn new(path_buf: PathBuf) -> File {
        File { path_buf }
    }

    pub fn from(string: String) -> File {
        File {
            path_buf: PathBuf::from(string),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path_buf
    }

    pub fn read_directory(&self) -> Result<Vec<File>, io::Error> {
        fn dir_entry_to_file(dir_entry: DirEntry) -> File {
            File::new(dir_entry.path())
        }
        let iterator = fs::read_dir(&self.path_buf)?;
        iterator
            .map(|result| result.map(dir_entry_to_file))
            .collect()
    }

    pub fn is_hidden(&self) -> bool {
        fn is_hidden_component(component: Component<'_>) -> bool {
            component != Component::CurDir
                && component != Component::ParentDir
                && component.as_os_str().to_string_lossy().starts_with('.')
        }
        self.path_buf
            .components()
            .next_back()
            .is_some_and(is_hidden_component)
    }

    pub fn is_directory(&self) -> bool {
        self.path_buf.is_dir()
    }

    pub fn is_symbolic_link(&self) -> bool {
        self.path_buf.is_symlink()
    }

    /// Fetch file metadata once, returning `Ok(None)` if the path does not exist.
    pub fn metadata_if_exists(&self) -> Result<Option<Metadata>, io::Error> {
        match fs::metadata(&self.path_buf) {
            Ok(meta) => Ok(Some(meta)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err),
        }
    }

    pub fn is_block_special(meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            meta.file_type().is_block_device()
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }

    pub fn is_character_special(meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            meta.file_type().is_char_device()
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }

    pub fn is_pipe(meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            meta.file_type().is_fifo()
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }

    /// Check if the file has the set-group-ID bit set.
    pub fn has_set_group_id(meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            meta.permissions().mode() & 0o2000 != 0
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }

    /// Check if the file has the set-user-ID bit set.
    pub fn has_set_user_id(meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            meta.permissions().mode() & 0o4000 != 0
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            false
        }
    }

    pub fn has_size_greater_than_zero(meta: &Metadata) -> bool {
        meta.len() > 0
    }

    /// Check if the file is readable by the current user.
    pub fn is_readable(&self, meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            let _ = meta;
            rustix::fs::access(
                self.path_buf.as_os_str().as_bytes(),
                rustix::fs::Access::READ_OK,
            )
            .is_ok()
        }
        #[cfg(not(unix))]
        {
            let _ = meta;
            true
        }
    }

    /// Check if the file is writable by the current user.
    pub fn is_writable(&self, meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            let _ = meta;
            rustix::fs::access(
                self.path_buf.as_os_str().as_bytes(),
                rustix::fs::Access::WRITE_OK,
            )
            .is_ok()
        }
        #[cfg(not(unix))]
        {
            !meta.permissions().readonly()
        }
    }

    /// Check if the file is executable by the current user.
    pub fn is_executable(&self, meta: &Metadata) -> bool {
        #[cfg(unix)]
        {
            let _ = meta;
            rustix::fs::access(
                self.path_buf.as_os_str().as_bytes(),
                rustix::fs::Access::EXEC_OK,
            )
            .is_ok()
        }
        #[cfg(not(unix))]
        {
            meta.is_file()
        }
    }

    pub fn clone_with_path_as_file_name(&self) -> Option<File> {
        self.path_buf.file_name().map(PathBuf::from).map(File::new)
    }

    /// Return the reference file's modification time for `-n` (defaults to UNIX_EPOCH if missing).
    pub fn last_modified_for_oldest(&self) -> Result<SystemTime, io::Error> {
        match self.metadata_if_exists()? {
            Some(meta) => meta.modified(),
            None => Ok(SystemTime::UNIX_EPOCH),
        }
    }

    /// Return the reference file's modification time for `-o` (`None` if missing).
    pub fn last_modified_for_newest(&self) -> Result<Option<SystemTime>, io::Error> {
        match self.metadata_if_exists()? {
            Some(meta) => meta.modified().map(Some),
            None => Ok(None),
        }
    }
}

impl Display for File {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path_buf.display())
    }
}

impl FromStr for File {
    type Err = std::convert::Infallible;

    fn from_str(str: &str) -> Result<Self, Self::Err> {
        PathBuf::from_str(str).map(File::new)
    }
}
