#![warn(clippy::all)]

//! Helpers for file handling.

use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Errors when handling files.
#[derive(Debug, thiserror::Error)]
#[error("File handling error")]
pub enum Error {
  /// IO error.
  #[error("IO error: {0}")]
  Io(#[from] io::Error),
}

/// Returns the file at the given path if it exists, or an Ok Result if it is not found.
///
/// Only returns an error if a problem occurs while opening an existing file.
///
/// # Arguments
///
/// * `path` - Path of the file to be opened.
pub fn open_existing(path: &Path) -> Result<Option<File>, Error> {
  match File::open(path) {
    Ok(f) => Ok(Some(f)),
    Err(e) => match e.kind() {
      io::ErrorKind::NotFound => Ok(None),
      _ => Err(Error::Io(e)),
    },
  }
}

/// Determines if the given database file is old.
///
/// # Arguments
///
/// * `file` - Database file to be checked.
/// * `duration` - The duration by which the file would be considered old.
pub fn older_than(file: &Option<File>, duration: Duration) -> bool {
  if let Some(f) = file
    && let Ok(md) = f.metadata()
    && let Ok(modified) = md.modified()
  {
    match SystemTime::now().duration_since(modified) {
      Ok(age) => return age >= duration,
      Err(_) => return true,
    }
  }

  // The file does not exist or its metadata or modification date could not be read.
  true
}

/// Reads the contents of a file into a leaked static buffer.
///
/// # Arguments
///
/// * `file` - The file path to read.
pub fn read_static(filename: &Path) -> Result<&'static [u8], Error> {
  Ok(Box::leak(fs::read(filename)?.into_boxed_slice()))
}

/// Creates a file and returns a buffered writer handle to it.
///
/// # Arguments
///
/// * `file` - The file path to create.
pub fn create_buffered(filename: &Path) -> Result<BufWriter<File>, Error> {
  Ok(BufWriter::new(File::create(filename)?))
}

/// A file that is written under a temporary name until it is complete.
///
/// The destination is only created or replaced by calling `commit`. If the object is
/// dropped before that, the temporary file is deleted and the destination is untouched.
pub struct PendingFile {
  path: PathBuf,
  tmp_path: PathBuf,
  /// Set to None once the file is closed.
  writer: Option<BufWriter<File>>,
}

impl PendingFile {
  /// Creates the temporary file next to the given destination.
  ///
  /// # Arguments
  ///
  /// * `path` - The destination path of the file.
  pub fn create(path: &Path) -> Result<Self, Error> {
    let mut tmp_path = path.as_os_str().to_owned();
    tmp_path.push(".tmp");
    let tmp_path = PathBuf::from(tmp_path);
    let writer = BufWriter::new(File::create(&tmp_path)?);
    Ok(Self { path: path.to_owned(), tmp_path, writer: Some(writer) })
  }

  /// Returns a buffered writer to the temporary file.
  pub fn writer(&mut self) -> impl Write {
    self.writer.as_mut().expect("The file is open until it is committed")
  }

  /// Writes out any buffered data and moves the temporary file to its destination.
  pub fn commit(mut self) -> Result<(), Error> {
    self.writer().flush()?;
    // The file has to be closed before it can be moved on some platforms.
    self.writer = None;
    fs::rename(&self.tmp_path, &self.path)?;
    Ok(())
  }
}

impl Drop for PendingFile {
  fn drop(&mut self) {
    // The file has to be closed before it can be deleted on some platforms.
    self.writer = None;
    // This fails when the file has already been moved to its destination.
    let _ = fs::remove_file(&self.tmp_path);
  }
}
