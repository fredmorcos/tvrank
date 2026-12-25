#![warn(clippy::all)]

use std::error::Error;
use std::str::FromStr;

use tvrank::imdb::{Imdb, ImdbQuery};
use tvrank::utils::search::SearchString;

fn main() -> Result<(), Box<dyn Error>> {
  let cache_dir = tempfile::Builder::new().prefix("tvrank_").tempdir()?;
  let imdb = Imdb::new(cache_dir.path(), false, |_, _| {})?;

  let title = "city of god";
  let year = 2002;

  println!("Matches for {title} and {year:?}:");

  let search_string = SearchString::from_str(title)?;
  for title in imdb.by_title_and_year(&search_string, year, ImdbQuery::Movies) {
    let id = title.title_id();

    println!("ID: {id}");
    println!("Primary name: {}", title.primary_title());
    if let Some(original_title) = title.original_title() {
      println!("Original name: {original_title}");
    } else {
      println!("Original name: N/A");
    }

    if let Some(rating) = title.rating() {
      println!("Rating: {}/100 ({} votes)", rating.rating(), rating.votes());
    } else {
      println!("Rating: N/A");
    }

    if let Some(runtime) = title.runtime() {
      println!("Runtime: {}", humantime::format_duration(runtime));
    } else {
      println!("Runtime: N/A");
    }

    println!("Genres: {}", title.genres());
    println!("--");
  }

  Ok(())
}
