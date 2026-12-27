#![warn(clippy::all)]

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
  /// The databases are fetched from IMDB. Use [`Service::new_with_source`] to fetch them
  /// from somewhere else.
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
    Self::new_with_source(cache_dir, force_db_update, &Url::parse(IMDB_URL)?, progress_fn)
  }

  /// Returns a Service struct holding movies/series databases fetched from a custom source
  ///
  /// The source must provide `title.basics.tsv.gz` and `title.ratings.tsv.gz` directly under
  /// its URL, in the same format as <https://datasets.imdbws.com/>.
  ///
  /// The source is only used when the databases are fetched. Databases which are already
  /// cached and up-to-date are kept even if they came from another source, unless
  /// `force_db_update` is true.
  ///
  /// # Arguments
  ///
  /// * `cache_dir` - Directory path of the database files.
  /// * `force_db_update` - True if the databases should be updated regardless of their age.
  /// * `source` - Base URL to fetch the databases from.
  /// * `progress_fn` - Function that keeps track of the download progress.
  pub fn new_with_source(
    cache_dir: &Path,
    force_db_update: bool,
    source: &Url,
    progress_fn: impl Fn(Option<u64>, u64),
  ) -> Result<Self, Error> {
    let one_month = Duration::from_secs(60 * 60 * 24 * 30);

    let movies_db_filename = cache_dir.join(MOVIES_DB_FILENAME);
    let series_db_filename = cache_dir.join(SERIES_DB_FILENAME);
    Self::ensure_db_files(
      &movies_db_filename,
      &series_db_filename,
      one_month,
      force_db_update,
      source,
      progress_fn,
    )?;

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
  /// * `source` - Base URL to fetch the databases from.
  /// * `progress_fn` - Function that keeps track of the download progress.
  fn ensure_db_files(
    movies_db_filename: &Path,
    series_db_filename: &Path,
    max_age: Duration,
    force_db_update: bool,
    source: &Url,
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

      debug!("Fetching IMDB database from {source}");
      let basics_response = io_net::get_response(Self::source_file_url(source, BASICS_FILENAME)?)?;
      let ratings_response = io_net::get_response(Self::source_file_url(source, RATINGS_FILENAME)?)?;

      // Creating the files truncates existing ones, so only do it once the source responded.
      let movies_db_writer = io_file::create_buffered(movies_db_filename)?;
      let series_db_writer = io_file::create_buffered(series_db_filename)?;

      let content_length = match (basics_response.content_length(), ratings_response.content_length()) {
        (None, _) | (_, None) => None,
        (Some(basics_content_length), Some(ratings_content_length)) => {
          Some(basics_content_length + ratings_content_length)
        }
      };

      progress_fn(content_length, 0);

      let basics_fetcher = io_net::make_fetcher(basics_response, |bytes| progress_fn(None, bytes));
      let ratings_fetcher = io_net::make_fetcher(ratings_response, |bytes| progress_fn(None, bytes));

      tsv_import(ratings_fetcher, basics_fetcher, movies_db_writer, series_db_writer)?;
    } else {
      debug!("IMDB database exists and is less than a month old");
    }

    Ok(())
  }

  /// Returns the URL of a file directly under the URL of a source.
  ///
  /// # Arguments
  ///
  /// * `source` - Base URL of the source, with or without a trailing slash.
  /// * `filename` - Name of the file.
  fn source_file_url(source: &Url, filename: &str) -> Result<Url, Error> {
    let mut source = source.clone();
    // Without a trailing slash, `Url::join` replaces the last segment of the path.
    if !source.path().ends_with('/') {
      source.set_path(&format!("{}/", source.path()));
    }
    Ok(source.join(filename)?)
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
  use std::io::{BufRead, BufReader, Read, Write};
  use std::net::TcpListener;
  use std::str::FromStr;
  use std::thread;

  use flate2::Compression;
  use flate2::read::GzEncoder;

  fn gzip(reader: impl BufRead) -> Vec<u8> {
    let mut data = Vec::new();
    GzEncoder::new(reader, Compression::fast()).read_to_end(&mut data).unwrap();
    data
  }

  /// Serves the test data under `/mirror/` and returns the URL of the server.
  fn serve_test_data() -> Url {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();

    thread::spawn(move || {
      for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        let request: Vec<_> = BufReader::new(&stream)
          .lines()
          .map(|line| line.unwrap())
          .take_while(|line| !line.is_empty())
          .collect();
        let (status, body) = match request[0].split(' ').nth(1).unwrap() {
          "/mirror/title.basics.tsv.gz" => ("200 OK", gzip(make_basics_reader())),
          "/mirror/title.ratings.tsv.gz" => ("200 OK", gzip(make_ratings_reader())),
          _ => ("404 Not Found", b"Not Found".to_vec()),
        };
        let length = body.len();
        write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n").unwrap();
        stream.write_all(&body).unwrap();
      }
    });

    url
  }

  #[test]
  fn test_source_file_url() {
    for (source, expected) in [
      (IMDB_URL, "https://datasets.imdbws.com/title.basics.tsv.gz"),
      ("https://example.com", "https://example.com/title.basics.tsv.gz"),
      ("https://example.com/a/b", "https://example.com/a/b/title.basics.tsv.gz"),
      ("https://example.com/a/b/", "https://example.com/a/b/title.basics.tsv.gz"),
    ] {
      let source = Url::parse(source).unwrap();
      assert_eq!(Service::source_file_url(&source, BASICS_FILENAME).unwrap().as_str(), expected);
    }
  }

  #[test]
  fn test_new_with_source() {
    let dir = tempfile::tempdir().unwrap();
    let source = serve_test_data().join("mirror").unwrap();

    let service = Service::new_with_source(dir.path(), false, &source, |_, _| {}).unwrap();

    let title = SearchString::from_str("carmencita").unwrap();
    let titles = service.by_title(&title, Query::Movies);
    assert_eq!(titles.len(), 1);
    assert_eq!(titles[0].primary_title(), "Carmencita");
  }

  #[test]
  fn test_unavailable_source_keeps_existing_db_files() {
    let dir = tempfile::tempdir().unwrap();
    let movies = dir.path().join(MOVIES_DB_FILENAME);
    let series = dir.path().join(SERIES_DB_FILENAME);
    fs::write(&movies, "old movies").unwrap();
    fs::write(&series, "old series").unwrap();
    let source = serve_test_data().join("wrong").unwrap();

    let res = Service::new_with_source(dir.path(), true, &source, |_, _| {});

    assert!(matches!(res, Err(Error::Net(_))));
    assert_eq!(fs::read(&movies).unwrap(), b"old movies");
    assert_eq!(fs::read(&series).unwrap(), b"old series");
  }
}
