//! Finds the addresses of websites and mails in a text, such as "www.example.com"
//! in the middle of a sentence.

use crate::font::UNKNOWN;
use std::ops::Range;

/// An address with its place in the text, as the browser or the mail program needs it.
type Found = (Range<usize>, String);

/// All addresses in a line of text. Without "https://" or "www." it could be anything,
/// such as the name of a file.
pub fn find_all(line: &str) -> Vec<Found> {
    let mut out = vec![];
    let mut start = 0;
    for part in line.split_inclusive(is_border) {
        let word = part.trim_end_matches(is_border);
        // An address with an unknown letter would lead somewhere else.
        if !word.contains(UNKNOWN) {
            let found = website(word).map_or_else(|| mails(word), |found| vec![found]);
            out.extend(found.into_iter().map(|(at, address)| (start + at.start..start + at.end, address)));
        }
        start += part.len();
    }
    out
}

/// What is never in an address, but can be right beside it.
fn is_border(c: char) -> bool {
    c.is_whitespace() || c.is_control() || "<>\"“”„«»‹›|".contains(c)
}

fn website(word: &str) -> Option<Found> {
    let lower = word.to_ascii_lowercase();
    // Not in the middle of something else, such as a mail address.
    let is_start = |at: &usize| !word[..*at].ends_with(|c: char| c.is_alphanumeric() || "@/.-_".contains(c));
    let begin = |with: &&str| lower.match_indices(*with).map(|(at, _)| at).find(is_start);
    let start = ["https://", "http://", "www."].iter().filter_map(begin).min()?;
    let address = without_end(&word[start..]);
    let is_short = lower[start..].starts_with("www.");
    let rest = if is_short { address } else { address.split_once("://")?.1 };
    let host = rest.split(['/', '?', '#', ':']).next()?;
    let (is_whole, address_to_open) = if is_short {
        (host.matches('.').count() > 1 && has_ending(host), format!("https://{address}"))
    } else {
        (host.contains('.') || host == "localhost", address.into())
    };
    (is_name(host) && is_whole).then_some((start..start + address.len(), address_to_open))
}

/// Without what belongs to the sentence around it, such as a full stop.
fn without_end(mut address: &str) -> &str {
    while let Some(last) = address.chars().next_back() {
        let count = |c: char| address.matches(c).count();
        let is_extra = match last {
            '.' | ',' | ';' | ':' | '!' | '?' | '\'' | '’' | '‘' | '…' => true,
            // Some addresses have brackets of their own.
            ')' => count(')') > count('('),
            ']' => count(']') > count('['),
            '}' => count('}') > count('{'),
            _ => false,
        };
        if !is_extra {
            break;
        }
        address = &address[..address.len() - last.len_utf8()];
    }
    address
}

/// There can be several in a word, such as "jane@example.com,john@example.com".
fn mails(word: &str) -> Vec<Found> {
    let mail = |(at, _): (usize, &str)| {
        let before = word[..at].trim_end_matches(|c: char| c.is_alphanumeric() || "._%+-".contains(c));
        let name = word[before.len()..at].trim_start_matches(['.', '-']);
        let after = &word[at + 1..];
        let end = after.find(|c: char| !c.is_alphanumeric() && !".-".contains(c)).unwrap_or(after.len());
        let host = after[..end].trim_end_matches(['.', '-']);
        let place = at - name.len()..at + 1 + host.len();
        let is_mail = !name.is_empty() && host.contains('.') && is_name(host) && has_ending(host);
        is_mail.then(|| (place, format!("mailto:{name}@{host}")))
    };
    word.match_indices('@').filter_map(mail).collect()
}

/// Endings of mail addresses that begin like a shorter one, such as ".co".
const LONG_ENDINGS: [&str; 5] = ["com", "info", "net", "org", "edu"];

/// Whether a mail address at the end of a line only is complete with the word the next
/// line begins with. In a narrow cell of a table, it is divided without a hyphen.
pub fn goes_on(upper: &str, lower: &str) -> bool {
    let (Some(start), Some(rest)) = (upper.split_whitespace().next_back(), lower.split_whitespace().next()) else { return false };
    let whole = format!("{start}{rest}");
    let found = mails(&whole);
    let [(place, _)] = &found[..] else { return false };
    if start.matches('@').count() != 1 || place.end <= start.len() {
        return false;
    }
    let ending = |address: &str| address.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    let is_cut_off = || ending(start).len() < ending(&whole[..place.end]).len() && LONG_ENDINGS.contains(&&ending(&whole[..place.end])[..]);
    mails(start).is_empty() || !rest.contains('.') && is_cut_off()
}

/// Whether two lines begin with a mail address each, and the upper one is nothing else.
/// Such lines are entries of a list or a table, even if they are equally long.
pub fn are_entries(upper: &str, lower: &str) -> bool {
    let is_single = upper.split_whitespace().count() == 1;
    is_single && upper.contains('@') && lower.split_whitespace().next().is_some_and(|w| w.contains('@'))
}

/// Whether a computer can have this name.
fn is_name(host: &str) -> bool {
    host.split('.').all(|part| !part.is_empty() && part.chars().all(|c| c.is_alphanumeric() || "-_".contains(c)))
}

/// Whether it ends like ".com" or ".de".
fn has_ending(host: &str) -> bool {
    let ending = host.rsplit('.').next().unwrap_or_default();
    ending.chars().count() > 1 && ending.chars().all(char::is_alphabetic)
}

#[cfg(test)]
mod tests {
    use super::{are_entries, find_all, goes_on};

    #[test]
    fn addresses_are_found_in_sentences() {
        for (line, written, address) in [
            ("See www.example.com.", "www.example.com", "https://www.example.com"),
            ("(https://example.com/a_(b)?c=d,e)", "https://example.com/a_(b)?c=d,e", "https://example.com/a_(b)?c=d,e"),
            ("Größe: „http://example.com/ä“!", "http://example.com/ä", "http://example.com/ä"),
            ("Web:WWW.Example.com/a", "WWW.Example.com/a", "https://WWW.Example.com/a"),
            ("http://localhost:3000, for tests", "http://localhost:3000", "http://localhost:3000"),
            ("E-Mail:jane.doe+a@example.co.uk;", "jane.doe+a@example.co.uk", "mailto:jane.doe+a@example.co.uk"),
            ("jane@www.example.com", "jane@www.example.com", "mailto:jane@www.example.com"),
        ] {
            let found = find_all(line);
            assert_eq!(found.len(), 1, "{line}: {found:?}");
            let (place, whole) = &found[0];
            assert_eq!((&line[place.clone()], &whole[..]), (written, address));
        }
        assert_eq!(find_all("jane@example.com,john@example.com or www.example.com").len(), 3);
    }

    #[test]
    fn divided_mail_addresses_are_recognized() {
        for (upper, lower) in [
            ("JANE.DOE@EXAMP", "LE.COM"), ("jane@example.", "com"), ("Mail: jane@example.co", "m or by phone"), ("jane@", "example.com"),
        ] {
            assert!(goes_on(upper, lower), "{upper} {lower}");
        }
        for (upper, lower) in [
            ("jane@example.com", "Berlin"), ("jane@example.com", "john@example.com"), ("jane@example.de", "m"), ("jane@home", "Berlin"),
            ("jane@example.co", "Main St."), ("Jane", "jane@example.com"), ("", ""),
        ] {
            assert!(!goes_on(upper, lower), "{upper} {lower}");
        }
        assert!(are_entries("jane@example.com", "john@example.com"));
        assert!(!are_entries("To: jane@example.com,", "john@example.com") && !are_entries("jane@example.com", "Berlin"));
    }

    #[test]
    fn other_words_are_no_addresses() {
        for line in [
            "", "readme.txt and example.com", "www.", "www.example", "http://", "https://www.", "@jane", "jane@home", "3@4.5",
            "file:///tmp/a.txt", "javascript:alert(1)", "https://exam\u{FFFD}le.com", "awww.nice.example",
        ] {
            assert!(find_all(line).is_empty(), "{line}");
        }
    }
}
