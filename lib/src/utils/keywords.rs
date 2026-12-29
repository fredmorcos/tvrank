//! A set of keywords used to search for titles.

use std::collections::HashSet;
use std::str::FromStr;

use crate::utils::search::{SearchString, SearchStringError};

pub use self::Error as KeywordSetError;

/// Error type for keyword set construction.
#[derive(Debug, thiserror::Error)]
#[error("Keyword set error")]
pub enum Error {
  /// Thrown if there are no keywords left after dropping the single-character ones.
  #[error("No keywords to search for (a single character only works on its own)")]
  IsEmpty,
  /// Thrown if a keyword is not a valid search string.
  #[error("Invalid keyword: {0}")]
  SearchString(#[from] SearchStringError),
}

/// A non-empty set of unique and lowercase keywords.
///
/// Single-character keywords are dropped, unless there is only one keyword.
#[derive(Debug)]
pub struct KeywordSet {
  keywords: Vec<SearchString>,
}

impl KeywordSet {
  /// Return the keywords as a slice.
  pub fn as_slice(&self) -> &[SearchString] {
    &self.keywords
  }
}

impl FromStr for KeywordSet {
  type Err = Error;

  fn from_str(value: &str) -> Result<Self, Self::Err> {
    let mut keywords: HashSet<_> =
      value.split_whitespace().map(SearchString::from_str).collect::<Result<_, _>>()?;

    if keywords.len() > 1 {
      keywords.retain(|kw| kw.as_str().len() > 1);
    }

    if keywords.is_empty() {
      return Err(Error::IsEmpty);
    }

    Ok(Self { keywords: keywords.into_iter().collect() })
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn keywords(value: &str) -> Vec<String> {
    let keyword_set = KeywordSet::from_str(value).unwrap();
    let mut keywords: Vec<_> = keyword_set.as_slice().iter().map(|kw| kw.as_str().to_string()).collect();
    keywords.sort();
    keywords
  }

  #[test]
  fn empty() {
    for value in ["", "  "] {
      assert!(matches!(KeywordSet::from_str(value), Err(Error::IsEmpty)), "value `{value}`");
    }
  }

  #[test]
  fn only_single_characters() {
    for value in ["a b", "a b a"] {
      assert!(matches!(KeywordSet::from_str(value), Err(Error::IsEmpty)), "value `{value}`");
    }
  }

  #[test]
  fn one_single_character() {
    assert_eq!(keywords("X"), ["x"]);
    assert_eq!(keywords("X X"), ["x"]);
  }

  #[test]
  fn drop_single_characters() {
    assert_eq!(keywords("a movie"), ["movie"]);
    assert_eq!(keywords("a movie b title"), ["movie", "title"]);
  }

  #[test]
  fn duplicates_ignore_case() {
    assert_eq!(keywords("X x"), ["x"]);
    assert_eq!(keywords("The the"), ["the"]);
  }
}
