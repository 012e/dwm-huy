pub mod config;
pub mod file;

use crate::config::Config;
use crate::file::File;
use std::fs::Metadata;
use std::io::{self, BufRead, Write};
use std::time::SystemTime;

pub struct App {
    pub config: Config,
}

impl App {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    pub fn run(self, stdin: &mut dyn BufRead, stdout: &mut dyn Write) -> Result<bool, io::Error> {
        let files = self.files(stdin)?;
        let oldest_mtime = match &self.config.oldest_file {
            Some(oldest) => Some(oldest.last_modified_for_oldest()?),
            None => None,
        };
        let newest_mtime = match &self.config.newest_file {
            Some(newest) => newest.last_modified_for_newest()?,
            None => None,
        };

        let mut any_passed = false;
        for file in files {
            if self.test(&file, oldest_mtime, newest_mtime)? {
                any_passed = true;
                self.write(stdout, &file)?;
            }
        }
        stdout.flush()?;

        Ok(any_passed)
    }

    pub fn files(&self, stdin: &mut dyn BufRead) -> Result<Vec<File>, io::Error> {
        let files = if self.config.files.is_empty() {
            stdin
                .lines()
                .map(|result| result.map(File::from))
                .collect::<Result<_, _>>()?
        } else {
            self.config.files.clone()
        };

        if self.config.test_contents_of_directories {
            self.expand_directories(files)
        } else {
            Ok(files)
        }
    }

    fn expand_directories(&self, files: Vec<File>) -> Result<Vec<File>, io::Error> {
        files.into_iter().try_fold(Vec::new(), |mut acc, file| {
            acc.extend(self.expand_directory(file)?);
            Ok(acc)
        })
    }

    fn expand_directory(&self, file: File) -> Result<Vec<File>, io::Error> {
        if file.is_directory() {
            match file.read_directory() {
                Ok(entries) => Ok(entries),
                Err(err)
                    if matches!(
                        err.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
                    ) =>
                {
                    Ok(Vec::new())
                }
                Err(err) => Err(err),
            }
        } else {
            Ok(vec![file])
        }
    }

    /// Test that a file passes all configured tests.
    ///
    /// Each test is optional. If a test is disabled, the result is true by default. Only if it's
    /// enabled do we test the given file. We combine each test with logical AND and invert if
    /// `-v` is set.
    fn test(
        &self,
        file: &File,
        oldest_mtime: Option<SystemTime>,
        newest_mtime: Option<SystemTime>,
    ) -> Result<bool, io::Error> {
        let passes_all_tests = if self.config.requires_each_file_is_hidden && !file.is_hidden() {
            false
        } else if let Some(meta) = file.metadata_if_exists()? {
            self.test_with_metadata(file, &meta, oldest_mtime, newest_mtime)?
        } else {
            false
        };

        Ok(if self.config.has_inverted_tests {
            !passes_all_tests
        } else {
            passes_all_tests
        })
    }

    fn test_with_metadata(
        &self,
        file: &File,
        meta: &Metadata,
        oldest_mtime: Option<SystemTime>,
        newest_mtime: Option<SystemTime>,
    ) -> Result<bool, io::Error> {
        if let Some(oldest) = oldest_mtime {
            if meta.modified()? <= oldest {
                return Ok(false);
            }
        }
        if let Some(newest) = newest_mtime {
            if meta.modified()? >= newest {
                return Ok(false);
            }
        }

        let passes = (!self.config.requires_each_file_is_block_special
            || File::is_block_special(meta))
            && (!self.config.requires_each_file_is_character_special
                || File::is_character_special(meta))
            && (!self.config.requires_each_file_is_directory || meta.is_dir())
            && (!self.config.requires_each_file_is_file || meta.is_file())
            && (!self.config.requires_each_file_has_set_group_id || File::has_set_group_id(meta))
            && (!self.config.requires_each_file_is_symbolic_link || file.is_symbolic_link())
            && (!self.config.requires_each_file_is_pipe || File::is_pipe(meta))
            && (!self.config.requires_each_file_is_readable || file.is_readable(meta))
            && (!self.config.requires_each_file_has_size_greater_than_zero
                || File::has_size_greater_than_zero(meta))
            && (!self.config.requires_each_file_has_set_user_id || File::has_set_user_id(meta))
            && (!self.config.requires_each_file_is_writable || file.is_writable(meta))
            && (!self.config.requires_each_file_is_executable || file.is_executable(meta));

        Ok(passes)
    }

    fn write(&self, stdout: &mut dyn Write, file: &File) -> Result<(), io::Error> {
        if !self.config.quiet {
            if self.config.test_contents_of_directories {
                let name = file
                    .clone_with_path_as_file_name()
                    .expect("contents of the directory won't include '..'");
                writeln!(stdout, "{name}")?;
            } else {
                writeln!(stdout, "{file}")?;
            }
        }
        Ok(())
    }
}
