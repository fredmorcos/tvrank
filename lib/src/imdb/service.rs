#![warn(clippy::all)]

use std::io::BufRead;
use std::path::Path;
use std::time::{Duration, Instant};

use crate::imdb::db::Query;
use crate::imdb::db_binary::ServiceDbFromBinary;
use crate::imdb::title::Title;
use crate::imdb::title_id::TitleId;
use crate::imdb::tsv_import::tsv_import;
use crate::utils::io::file as io_file;
use crate::utils::io::net as io_net;
use crate::utils::search::SearchString;

use aho_corasick::AhoCorasick;
use humantime::format_duration;
use log::{debug, log_enabled};
use reqwest::Url;

/// Errors when creating service.
#[derive(Debug, thiserror::Error)]
#[error("Error creating IMDB service")]
pub enum Error {
  /// File-related error.
  #[error("File handling error: {0}")]
  File(#[from] crate::utils::io::file::Error),
  /// Networking-related error.
  #[error("Network handling error: {0}")]
  Net(#[from] crate::utils::io::net::Error),
  /// Database loading error.
  #[error("Error loading database: {0}")]
  Db(#[from] crate::imdb::db_binary::Error),
  /// URL parsing error.
  #[error("Error parsing URL: {0}")]
  UrlParsing(#[from] url::ParseError),
  /// TSV conversion error.
  #[error("Error importing from TSV to binary database: {0}")]
  TsvImport(#[from] crate::imdb::tsv_import::Error),
}

/// Struct providing the movies and series databases and the related services.
pub struct Service {
  service_db: ServiceDbFromBinary,
}

const IMDB_URL: &str = "https://datasets.imdbws.com/";
const BASICS_FILENAME: &str = "title.basics.tsv.gz";
const RATINGS_FILENAME: &str = "title.ratings.tsv.gz";

const MOVIES_DB_FILENAME: &str = "imdb-movies.tvrankdb";
const SERIES_DB_FILENAME: &str = "imdb-series.tvrankdb";

impl Service {
  /// Returns a Service struct holding movies/series databases
  ///
  /// # Arguments
  ///
  /// * `cache_dir` - Directory path of the database files.
  /// * `force_db_update` - True if the databases should be updated regardless of their age.
  /// * `progress_fn` - Function that keeps track of the download progress.
  pub fn new(
    cache_dir: &Path,
    force_db_update: bool,
    progress_fn: impl Fn(Option<u64>, u64),
  ) -> Result<Self, Error> {
    let one_month = Duration::from_secs(60 * 60 * 24 * 30);

    let movies_db_filename = cache_dir.join(MOVIES_DB_FILENAME);
    let series_db_filename = cache_dir.join(SERIES_DB_FILENAME);
    Self::ensure_db_files(&movies_db_filename, &series_db_filename, one_month, force_db_update, progress_fn)?;

    let start = Instant::now();
    let movies_data = io_file::read_static(&movies_db_filename)?;
    let series_data = io_file::read_static(&series_db_filename)?;
    debug!("Read IMDB database in {}", format_duration(Instant::now().duration_since(start)));

    let start = Instant::now();
    let service = Self { service_db: ServiceDbFromBinary::new(movies_data, series_data)? };
    debug!("Parsed IMDB database in {}", format_duration(Instant::now().duration_since(start)));

    if log_enabled!(log::Level::Debug) {
      let (total_movies, total_series) = service.service_db.n_entries();
      let total_entries = total_movies + total_series;
      debug!("IMDB: {total_movies} movies and {total_series} series ({total_entries} entries)");
    }

    Ok(service)
  }

  /// Ensures that the movies and series databases exist and are up-to-date.
  ///
  /// The databases are created if they don't exist, and updated if they are outdated or
  /// if the force_db_update parameter is set to true.
  ///
  /// # Arguments
  ///
  /// * `movies_db_filename` - Path to the movies database.
  /// * `series_db_filename` - Path to the series database.
  /// * `force_db_update` - True if the databases should be updated regardless of their age.
  /// * `progress_fn` - Function that keeps track of the download progress.
  fn ensure_db_files(
    movies_db_filename: &Path,
    series_db_filename: &Path,
    max_age: Duration,
    force_db_update: bool,
    progress_fn: impl Fn(Option<u64>, u64),
  ) -> Result<(), Error> {
    let needs_update = {
      force_db_update
        || io_file::older_than(&io_file::open_existing(movies_db_filename)?, max_age)
        || io_file::older_than(&io_file::open_existing(series_db_filename)?, max_age)
    };

    if needs_update {
      if force_db_update {
        debug!("Force-update is enabled, IMDB database is going to be re-fetched and built");
      } else {
        debug!("IMDB database does not exist or is more than a month old, going to fetch and build");
      }

      let imdb_url = Url::parse(IMDB_URL)?;
      let basics_response = io_net::get_response(imdb_url.join(BASICS_FILENAME)?)?;
      let ratings_response = io_net::get_response(imdb_url.join(RATINGS_FILENAME)?)?;

      let content_length = match (basics_response.content_length(), ratings_response.content_length()) {
        (None, _) | (_, None) => None,
        (Some(basics_content_length), Some(ratings_content_length)) => {
          Some(basics_content_length + ratings_content_length)
        }
      };

      progress_fn(content_length, 0);

      let basics_fetcher = io_net::make_fetcher(basics_response, |bytes| progress_fn(None, bytes));
      let ratings_fetcher = io_net::make_fetcher(ratings_response, |bytes| progress_fn(None, bytes));

      Self::import_db_files(ratings_fetcher, basics_fetcher, movies_db_filename, series_db_filename)?;
    } else {
      debug!("IMDB database exists and is less than a month old");
    }

    Ok(())
  }

  /// Imports TSV data into the movies and series database files.
  ///
  /// The existing database files are only replaced after the whole import succeeds. If an
  /// error occurs, they are left untouched and the partially written files are deleted.
  ///
  /// # Arguments
  ///
  /// * `ratings_reader` - TSV reader for ratings.
  /// * `basics_reader` - TSV reader for title data.
  /// * `movies_db_filename` - Path to the movies database.
  /// * `series_db_filename` - Path to the series database.
  fn import_db_files(
    ratings_reader: impl BufRead,
    basics_reader: impl BufRead,
    movies_db_filename: &Path,
    series_db_filename: &Path,
  ) -> Result<(), Error> {
    let mut movies_db_file = io_file::PendingFile::create(movies_db_filename)?;
    let mut series_db_file = io_file::PendingFile::create(series_db_filename)?;
    tsv_import(ratings_reader, basics_reader, movies_db_file.writer(), series_db_file.writer())?;
    movies_db_file.commit()?;
    series_db_file.commit()?;
    Ok(())
  }

  /// Query titles by ID.
  ///
  /// # Arguments
  ///
  /// * `id` - ID of the title to be queried.
  /// * `query` - Specifies if movies or series are queried.
  pub fn by_id(&'_ self, id: &TitleId, query: Query) -> Option<&'_ Title<'_>> {
    self.service_db.by_id(id, query)
  }

  /// Query titles by title.
  ///
  /// # Arguments
  ///
  /// * `title` - Title to be queried.
  /// * `query` - Specifies if movies or series are queried.
  pub fn by_title(&'_ self, title: &SearchString, query: Query) -> Vec<&'_ Title<'_>> {
    self.service_db.by_title(title, query)
  }

  /// Query titles by title and year.
  ///
  /// # Arguments
  ///
  /// * `title` - Title to be queried.
  /// * `year` - Release year of the title.
  /// * `query` - Specifies if movies or series are queried.
  pub fn by_title_and_year(&'_ self, title: &SearchString, year: u16, query: Query) -> Vec<&'_ Title<'_>> {
    self.service_db.by_title_and_year(title, year, query)
  }

  /// Query titles by keywords.
  ///
  /// # Arguments
  ///
  /// * `matcher` - Keyword matcher to use.
  /// * `query` - Specifies if movies or series are queried.
  pub fn by_keywords(&'_ self, matcher: &AhoCorasick, query: Query) -> Vec<&'_ Title<'_>> {
    self.service_db.by_keywords(matcher, query)
  }

  /// Query titles by keywords and year.
  ///
  /// # Arguments
  ///
  /// * `matcher` - Keyword matcher to use.
  /// * `year` - Release year of the title.
  /// * `query` - Specifies if movies or series are queried.
  pub fn by_keywords_and_year(
    &'_ self,
    matcher: &AhoCorasick,
    year: u16,
    query: Query,
  ) -> Vec<&'_ Title<'_>> {
    self.service_db.by_keywords_and_year(matcher, year, query)
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  use crate::imdb::testdata::{make_basics_reader, make_ratings_reader};

  use std::fs;
  use std::io::{self, BufReader, Read};

  /// A reader that always fails, to simulate an interrupted download.
  struct FailingReader;

  impl Read for FailingReader {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
      Err(io::Error::from(io::ErrorKind::ConnectionReset))
    }
  }

  fn make_interrupted_basics_reader() -> impl BufRead {
    make_basics_reader().chain(BufReader::new(FailingReader))
  }

  fn n_files(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
  }

  #[test]
  fn test_import_replaces_db_files() {
    let dir = tempfile::tempdir().unwrap();
    let movies = dir.path().join(MOVIES_DB_FILENAME);
    let series = dir.path().join(SERIES_DB_FILENAME);
    fs::write(&movies, "old movies").unwrap();
    fs::write(&series, "old series").unwrap();

    Service::import_db_files(make_ratings_reader(), make_basics_reader(), &movies, &series).unwrap();

    let mut expected_movies = Vec::new();
    let mut expected_series = Vec::new();
    tsv_import(make_ratings_reader(), make_basics_reader(), &mut expected_movies, &mut expected_series)
      .unwrap();
    assert!(!expected_movies.is_empty());
    assert_eq!(fs::read(&movies).unwrap(), expected_movies);
    assert_eq!(fs::read(&series).unwrap(), expected_series);
    assert_eq!(n_files(dir.path()), 2);
  }

  #[test]
  fn test_failed_import_deletes_partial_db_files() {
    let dir = tempfile::tempdir().unwrap();
    let movies = dir.path().join(MOVIES_DB_FILENAME);
    let series = dir.path().join(SERIES_DB_FILENAME);

    let res =
      Service::import_db_files(make_ratings_reader(), make_interrupted_basics_reader(), &movies, &series);

    assert!(res.is_err());
    assert_eq!(n_files(dir.path()), 0);
  }

  #[test]
  fn test_failed_import_keeps_existing_db_files() {
    let dir = tempfile::tempdir().unwrap();
    let movies = dir.path().join(MOVIES_DB_FILENAME);
    let series = dir.path().join(SERIES_DB_FILENAME);
    fs::write(&movies, "old movies").unwrap();
    fs::write(&series, "old series").unwrap();

    let res =
      Service::import_db_files(make_ratings_reader(), make_interrupted_basics_reader(), &movies, &series);

    assert!(res.is_err());
    assert_eq!(fs::read(&movies).unwrap(), b"old movies");
    assert_eq!(fs::read(&series).unwrap(), b"old series");
    assert_eq!(n_files(dir.path()), 2);
  }
}
