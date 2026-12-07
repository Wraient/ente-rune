//! The album file-name order: the official `Intl.Collator(undefined, { numeric: true,
//! sensitivity: "base" })` (`web/packages/media/collection-sort.ts:9-12`), approximated
//! without ICU: accents and case are ignored (NFD, combining marks dropped, lowercased) and
//! runs of ASCII digits compare by numeric value, so `IMG_2` sorts before `IMG_10`. Other
//! characters compare by code point, which differs from ICU even for some ASCII names: ICU
//! sorts all punctuation before digits in its own order (`a_1` < `a-1` < `a:1` < `a1`; here
//! `a-1` < `a1` < `a:1` < `a_1`), and reads non-ASCII digits (`IMG_٢`) as numbers. Known parity
//! gap, tracked in issue #121 and `docs/design/engine-queries.md`.
use std::cmp::Ordering;
use std::iter::Peekable;
use unicode_normalization::{UnicodeNormalization, char::is_combining_mark};

/// The SQLite collation name `album_timeline` sorts by.
pub(crate) const FILE_NAME_COLLATION: &str = "ente_file_name";

pub(crate) fn compare(a: &str, b: &str) -> Ordering {
    let mut a = folded(a).peekable();
    let mut b = folded(b).peekable();
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let order = number(&mut a).cmp_numeric(&number(&mut b));
                if order != Ordering::Equal {
                    return order;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

fn folded(text: &str) -> impl Iterator<Item = char> + '_ {
    text.nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .flat_map(char::to_lowercase)
}

/// One digit run without leading zeros (`007` equals `7`, as ICU numeric collation).
struct Number(String);

impl Number {
    fn cmp_numeric(&self, other: &Self) -> Ordering {
        self.0.len().cmp(&other.0.len()).then_with(|| self.0.cmp(&other.0))
    }
}

fn number(chars: &mut Peekable<impl Iterator<Item = char>>) -> Number {
    let mut digits = String::new();
    while let Some(ch) = chars.next_if(char::is_ascii_digit) {
        if !(digits.is_empty() && ch == '0') {
            digits.push(ch);
        }
    }
    Number(digits)
}

#[cfg(test)]
mod tests {
    use super::compare;
    use std::cmp::Ordering::{Equal, Greater, Less};

    #[test]
    fn digit_runs_compare_by_value_and_case_and_accents_are_ignored() {
        assert_eq!(compare("IMG_2.jpg", "IMG_10.jpg"), Less);
        assert_eq!(compare("img_10.jpg", "IMG_9.jpg"), Greater);
        assert_eq!(compare("IMG_007", "img_7"), Equal);
        assert_eq!(compare("Éclair", "eclair"), Equal);
        assert_eq!(compare("apple", "Mango"), Less);
        assert_eq!(compare("a1b", "a1"), Greater);
    }
}
