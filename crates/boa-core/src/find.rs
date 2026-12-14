//! Find / replace over a console's text (the editor's ⌘F / ⌘R bar): plain or
//! regex queries, case sensitivity and whole words, the replacement of one
//! match or of all of them. No UI: byte ranges over `&str`.
//!
//! - Plain queries match literally; regex queries use the `regex` crate's
//!   syntax with `^` / `$` at line ends. Empty matches (`^`, `a*`) are skipped:
//!   there is nothing to select or replace.
//! - Whole words: a match must not touch an identifier character (letters,
//!   digits, `_`, `$`, as in SQL names) on either side.
//! - Regex replacements expand `$1` / `${name}` (`$$` is a `$`) and the
//!   escapes `\n`, `\t` and `\\`; plain replacements are inserted as typed.

use std::ops::Range;

use regex::{Regex, RegexBuilder};

/// At most this many matches are listed (the bar shows "10000+").
pub const MAX_MATCHES: usize = 10_000;

/// The bar's toggles.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub case_sensitive: bool,
    pub whole_word: bool,
    pub regex: bool,
}

/// A compiled query.
#[derive(Debug, Clone)]
pub struct Finder {
    re: Regex,
    opts: FindOptions,
}

/// Starts or continues a name (SQL identifiers, as the tokenizer reads them).
fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

impl Finder {
    /// None for an empty query; an error message for an invalid regex.
    pub fn new(query: &str, opts: FindOptions) -> Result<Option<Self>, String> {
        if query.is_empty() {
            return Ok(None);
        }
        let pattern = if opts.regex {
            query.to_owned()
        } else {
            regex::escape(query)
        };
        let re = RegexBuilder::new(&pattern)
            .case_insensitive(!opts.case_sensitive)
            .multi_line(true)
            .size_limit(1 << 22)
            .build()
            .map_err(|e| match e {
                regex::Error::Syntax(s) => s.lines().last().unwrap_or("invalid regex").to_owned(),
                regex::Error::CompiledTooBig(_) => "regex too large".to_owned(),
                _ => "invalid regex".to_owned(),
            })?;
        Ok(Some(Self { re, opts }))
    }

    pub fn options(&self) -> FindOptions {
        self.opts
    }

    fn whole_word_at(text: &str, m: &Range<usize>) -> bool {
        let before = text[..m.start].chars().next_back();
        let after = text[m.end..].chars().next();
        !before.is_some_and(is_word_char) && !after.is_some_and(is_word_char)
    }

    /// The matches in `text`, in order, none empty (at most [`MAX_MATCHES`]:
    /// the ones highlighted and counted).
    pub fn matches(&self, text: &str) -> Vec<Range<usize>> {
        self.iter(text).take(MAX_MATCHES).collect()
    }

    /// Every match in `text`, uncapped (Replace All).
    pub fn all_matches(&self, text: &str) -> Vec<Range<usize>> {
        self.iter(text).collect()
    }

    fn iter<'t>(&'t self, text: &'t str) -> impl Iterator<Item = Range<usize>> + 't {
        self.re
            .find_iter(text)
            .map(|m| m.range())
            .filter(|m| !m.is_empty())
            .filter(move |m| !self.opts.whole_word || Self::whole_word_at(text, m))
    }

    /// What replaces the match at `m` (a range [`Self::matches`] returned).
    pub fn replacement(&self, text: &str, m: Range<usize>, with: &str) -> String {
        if !self.opts.regex {
            return with.to_owned();
        }
        let template = unescape(with);
        // Match again at the same place for the capture groups.
        let Some(caps) = self.re.captures_at(text, m.start).filter(|c| {
            c.get(0)
                .is_some_and(|g| g.start() == m.start && g.end() == m.end)
        }) else {
            return template;
        };
        let mut out = String::new();
        caps.expand(&template, &mut out);
        out
    }

    /// Replacing every match in `matches` (as [`Self::matches`] returned them)
    /// as one edit: the range from the first match's start to the last one's
    /// end, and its new text. None without matches.
    pub fn replace_all(
        &self,
        text: &str,
        matches: &[Range<usize>],
        with: &str,
    ) -> Option<(Range<usize>, String)> {
        let first = matches.first()?.start;
        let last = matches.last()?.end;
        let mut out = String::with_capacity(last - first);
        let mut at = first;
        for m in matches {
            out.push_str(&text[at..m.start]);
            out.push_str(&self.replacement(text, m.clone(), with));
            at = m.end;
        }
        Some((first..last, out))
    }
}

/// `\n`, `\t` and `\\` in a regex replacement (VS Code's); other backslashes stay.
fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// The match to go to from the caret: the first that starts at or after
/// `from` (wrapping to the first), or with `back` the last that ends at or
/// before `from` (wrapping to the last). None without matches.
pub fn match_from(matches: &[Range<usize>], from: usize, back: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    if back {
        let i = matches.partition_point(|m| m.end <= from);
        // `i` is the first ending after `from`: go before it (a match ending
        // right at `from`, adjacent to the current one, counts).
        Some(if i == 0 { matches.len() - 1 } else { i - 1 })
    } else {
        let i = matches.partition_point(|m| m.start < from);
        Some(if i == matches.len() { 0 } else { i })
    }
}

/// The bar's count: "3 of 12", "No results", "10000+ results" when capped.
pub fn count_label(total: usize, current: Option<usize>) -> String {
    if total == 0 {
        return "No results".to_owned();
    }
    let total_s = if total >= MAX_MATCHES {
        format!("{MAX_MATCHES}+")
    } else {
        total.to_string()
    };
    match current {
        Some(i) => format!("{} of {total_s}", i + 1),
        None => format!("{total_s} result{}", if total == 1 { "" } else { "s" }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn find(text: &str, q: &str, opts: FindOptions) -> Vec<&'static str> {
        let f = Finder::new(q, opts).unwrap().unwrap();
        // Leak for easy comparisons in tests.
        let text: &'static str = Box::leak(text.to_owned().into_boxed_str());
        f.matches(text).into_iter().map(|r| &text[r]).collect()
    }

    const PLAIN: FindOptions = FindOptions {
        case_sensitive: false,
        whole_word: false,
        regex: false,
    };

    #[test]
    fn empty_query_finds_nothing() {
        assert!(Finder::new("", PLAIN).unwrap().is_none());
    }

    #[test]
    fn plain_queries_are_literal_and_case_insensitive_by_default() {
        assert_eq!(
            find("Select a.* FROM a; select (1)", "select", PLAIN),
            ["Select", "select"]
        );
        // Regex metacharacters are literal.
        assert_eq!(find("a.* and a.b", "a.*", PLAIN), ["a.*"]);
        assert_eq!(find("count(*) (", "(", PLAIN), ["(", "("]);
    }

    #[test]
    fn case_sensitive() {
        let opts = FindOptions {
            case_sensitive: true,
            ..PLAIN
        };
        assert_eq!(find("Order order ORDER", "order", opts), ["order"]);
        // Non-ASCII folds too when insensitive.
        assert_eq!(find("ÄBC äbc", "äbc", PLAIN), ["ÄBC", "äbc"]);
    }

    #[test]
    fn whole_words_use_sql_name_characters() {
        let opts = FindOptions {
            whole_word: true,
            ..PLAIN
        };
        assert_eq!(
            find("id, order_id, o.id, id$x, (id)", "id", opts),
            ["id", "id", "id"]
        );
        assert_eq!(find("café cafés", "café", opts), ["café"]);
        // A query that is not a word still needs non-word neighbours.
        assert_eq!(find("a.b a.bc", "a.b", opts), ["a.b"]);
    }

    #[test]
    fn regex_queries() {
        let opts = FindOptions {
            regex: true,
            ..PLAIN
        };
        assert_eq!(
            find("o.id, c.id, total", r"\w+\.id", opts),
            ["o.id", "c.id"]
        );
        // ^ and $ work per line; empty matches are skipped.
        assert_eq!(
            find("select 1\nfrom t\nselect 2", "^select", opts),
            ["select", "select"]
        );
        assert!(find("abc", "x*", opts).is_empty());
        assert!(find("abc", "^", opts).is_empty());
    }

    #[test]
    fn invalid_regex_is_an_error_message() {
        let opts = FindOptions {
            regex: true,
            ..PLAIN
        };
        let err = Finder::new("(unclosed", opts).unwrap_err();
        assert!(err.contains("unclosed"), "{err}");
    }

    #[test]
    fn replacements_expand_groups_in_regex_mode_only() {
        let text = "o.id = c.customer_id";
        let re = Finder::new(
            r"(\w+)\.(\w+)",
            FindOptions {
                regex: true,
                ..PLAIN
            },
        )
        .unwrap()
        .unwrap();
        let ms = re.matches(text);
        assert_eq!(re.replacement(text, ms[0].clone(), "$2 of $1"), "id of o");
        assert_eq!(re.replacement(text, ms[1].clone(), "${1}_x"), "c_x");
        assert_eq!(re.replacement(text, ms[0].clone(), r"$1\n\t$$"), "o\n\t$");

        let plain = Finder::new("o.id", PLAIN).unwrap().unwrap();
        let ms = plain.matches(text);
        assert_eq!(plain.replacement(text, ms[0].clone(), "$1\\n"), "$1\\n");
    }

    #[test]
    fn replace_all_is_one_edit_over_the_matched_span() {
        let text = "select a, b from t where a = 1";
        let f = Finder::new(
            "a",
            FindOptions {
                whole_word: true,
                ..PLAIN
            },
        )
        .unwrap()
        .unwrap();
        let ms = f.matches(text);
        assert_eq!(ms.len(), 2);
        let (range, new) = f.replace_all(text, &ms, "alpha").unwrap();
        assert_eq!(range, 7..26);
        let mut out = text.to_owned();
        out.replace_range(range, &new);
        assert_eq!(out, "select alpha, b from t where alpha = 1");
        assert!(f.replace_all(text, &[], "x").is_none());
    }

    #[test]
    fn regex_replace_all_with_groups() {
        let text = "a1 b2 c3";
        let f = Finder::new(
            r"([a-z])(\d)",
            FindOptions {
                regex: true,
                ..PLAIN
            },
        )
        .unwrap()
        .unwrap();
        let ms = f.matches(text);
        let (range, new) = f.replace_all(text, &ms, "$2$1").unwrap();
        let mut out = text.to_owned();
        out.replace_range(range, &new);
        assert_eq!(out, "1a 2b 3c");
    }

    #[test]
    fn replace_all_sees_past_the_highlight_cap() {
        let text = "a".repeat(MAX_MATCHES + 1);
        let f = Finder::new("a", FindOptions::default()).unwrap().unwrap();
        assert_eq!(f.matches(&text).len(), MAX_MATCHES);
        let all = f.all_matches(&text);
        assert_eq!(all.len(), MAX_MATCHES + 1);
        let (range, new) = f.replace_all(&text, &all, "b").unwrap();
        let mut out = text.clone();
        out.replace_range(range, &new);
        assert_eq!(out, "b".repeat(MAX_MATCHES + 1));
    }

    #[test]
    fn next_and_previous_match_wrap() {
        let ms = vec![2..4, 10..12, 20..22];
        assert_eq!(match_from(&ms, 0, false), Some(0));
        assert_eq!(match_from(&ms, 2, false), Some(0));
        assert_eq!(match_from(&ms, 3, false), Some(1));
        assert_eq!(match_from(&ms, 21, false), Some(0), "wraps");
        assert_eq!(match_from(&ms, 21, true), Some(1));
        assert_eq!(match_from(&ms, 10, true), Some(0));
        assert_eq!(match_from(&ms, 2, true), Some(2), "wraps");
        assert_eq!(match_from(&[], 5, false), None);
        // Adjacent matches (`a` in `aaa`): back from the third is the second.
        let ms = vec![0..1, 1..2, 2..3];
        assert_eq!(match_from(&ms, 2, true), Some(1));
        assert_eq!(match_from(&ms, 1, true), Some(0));
        assert_eq!(match_from(&ms, 0, true), Some(2), "wraps");
    }

    #[test]
    fn count_labels() {
        assert_eq!(count_label(0, None), "No results");
        assert_eq!(count_label(1, None), "1 result");
        assert_eq!(count_label(12, None), "12 results");
        assert_eq!(count_label(12, Some(2)), "3 of 12");
        assert_eq!(count_label(MAX_MATCHES, Some(0)), "1 of 10000+");
    }
}
