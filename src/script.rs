//! Any selected text to sentences worth reading aloud.

/// One sentence, as shown and as spoken.
#[derive(Debug, Clone, PartialEq)]
pub struct Sentence {
    pub text: String,
    pub ends_paragraph: bool,
}

pub fn sentences(text: &str) -> Vec<Sentence> {
    let mut out = Vec::new();
    for paragraph in paragraphs(text) {
        let mut found = split(&paragraph);
        found.retain(|s| s.chars().any(char::is_alphanumeric));
        let last = found.len();
        out.extend(found.into_iter().enumerate().map(|(i, text)| Sentence { text, ends_paragraph: i + 1 == last }));
    }
    out
}

/// Joins lines that were only broken to fit a page, and keeps real breaks.
fn paragraphs(text: &str) -> Vec<String> {
    let text = text.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n").replace('\u{ad}', "");
    let longest = text.lines().map(|l| l.trim().chars().count()).max().unwrap_or(0);
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let (starts_item, line) = tidy(line);
        if line.is_empty() {
            open = false;
            continue;
        }
        // A line that stops well short of the longest one ended on purpose.
        let full = longest >= 40 && line.chars().count() * 10 >= longest * 7;
        match out.last_mut() {
            Some(last) if open && !starts_item => {
                let broken_word = last.ends_with('-')
                    && last.chars().rev().nth(1).is_some_and(char::is_lowercase)
                    && line.starts_with(char::is_lowercase);
                if broken_word {
                    last.pop();
                } else {
                    last.push(' ');
                }
                last.push_str(&line);
            }
            _ => out.push(line),
        }
        open = full;
    }
    out
}

/// Takes the markup off a line. Also says if the line starts a list item or a
/// heading, which never belongs to the line before it.
fn tidy(line: &str) -> (bool, String) {
    let mut rest = line.trim();
    let mut starts_item = false;
    for mark in ["- [ ] ", "- [x] ", "- ", "* ", "+ ", "• ", "◦ ", "▪ ", "– ", "> "] {
        if let Some(after) = rest.strip_prefix(mark) {
            (rest, starts_item) = (after.trim_start(), true);
            break;
        }
    }
    let heading = rest.trim_start_matches('#');
    if heading.len() < rest.len() && heading.starts_with(' ') {
        (rest, starts_item) = (heading.trim_start(), true);
    }
    let numbered = rest.trim_start_matches(|c: char| c.is_ascii_digit());
    starts_item |= numbered.len() < rest.len() && (numbered.starts_with(". ") || numbered.starts_with(") "));

    let rest = rest.replace("**", "").replace("__", "").replace('`', "");
    let words: Vec<String> = rest.split_whitespace().map(shorten_link).collect();
    (starts_item, words.join(" "))
}

/// `https://www.example.com/a?b=1` is heard, and shown, as `example.com`.
fn shorten_link(word: &str) -> String {
    let Some(start) = word.find("https://").or_else(|| word.find("http://")) else { return word.into() };
    let address = word[start..].split_once("://").unwrap().1;
    let end = address.find(|c: char| "/?#)]>\"'”,;".contains(c)).unwrap_or(address.len());
    let host = address[..end].trim_end_matches('.');
    let host = host.strip_prefix("www.").unwrap_or(host);
    let closing: String = {
        let tail: Vec<char> = word.chars().rev().take_while(|c| ")]>\"'”.,;:!?".contains(*c)).collect();
        tail.into_iter().rev().collect()
    };
    format!("{}{host}{closing}", &word[..start])
}

const ABBREVIATIONS: [&str; 34] = [
    "mr", "mrs", "ms", "dr", "prof", "st", "sr", "jr", "vs", "etc", "eg", "ie", "e.g", "i.e", "cf", "al", "fig",
    "figs", "eq", "sec", "ch", "no", "nos", "vol", "pp", "p", "approx", "est", "inc", "ltd", "co", "corp", "dept", "gen",
];

fn split(paragraph: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut start = 0;
    for (at, blank) in paragraph.match_indices(' ') {
        if at >= start && ends_sentence(&paragraph[start..at], &paragraph[at + blank.len()..]) {
            out.push(paragraph[start..at].into());
            start = at + blank.len();
        }
    }
    out.push(paragraph[start..].into());
    // A stray "Yes." or "1." sounds better together with what follows.
    let mut joined: Vec<String> = Vec::new();
    for sentence in out {
        match joined.last_mut() {
            Some(last) if last.chars().count() < 12 => {
                last.push(' ');
                last.push_str(&sentence);
            }
            _ => joined.push(sentence),
        }
    }
    joined
}

fn ends_sentence(before: &str, after: &str) -> bool {
    let bare = before.trim_end_matches(['"', '\'', '”', '’', ')', ']', '»']);
    if !bare.ends_with(['.', '!', '?', '…']) {
        return false;
    }
    let next = after.trim_start_matches(['"', '\'', '“', '‘', '(', '[', '«']).chars().next();
    if next.is_some_and(char::is_lowercase) {
        return false;
    }
    if !bare.ends_with('.') || bare.ends_with("..") {
        return true;
    }
    let word = bare[..bare.len() - 1].rsplit([' ', '(', '“', '"']).next().unwrap_or("");
    let is_initial = word.chars().count() == 1 && word.chars().all(char::is_uppercase) && word != "I";
    // "etc." and "Inc." can end a sentence; before a capital they usually do.
    let lower = word.to_lowercase();
    let may_end = matches!(lower.as_str(), "etc" | "inc" | "ltd" | "co" | "corp" | "jr" | "sr");
    may_end || !(is_initial || ABBREVIATIONS.contains(&lower.as_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(text: &str) -> Vec<String> {
        sentences(text).into_iter().map(|s| s.text).collect()
    }

    #[test]
    fn abbreviations_and_initials_do_not_end_sentences() {
        assert_eq!(
            texts("Dr. Smith met J. R. Tolkien at 9.30. They spoke, e.g. about trees. “Really?” she asked. Yes!"),
            ["Dr. Smith met J. R. Tolkien at 9.30.", "They spoke, e.g. about trees.", "“Really?” she asked.", "Yes!"]
        );
    }

    #[test]
    fn wrapped_lines_are_joined_and_short_ones_kept() {
        let text = "Chapter One\nThis paragraph was copied from a page that is narrow, so its exam-\nple lines were broken wherever the paper happened to end, not\nwhere the writer wanted.\n\nNext paragraph.";
        assert_eq!(
            texts(text),
            [
                "Chapter One",
                "This paragraph was copied from a page that is narrow, so its example lines were broken wherever the paper happened to end, not where the writer wanted.",
                "Next paragraph."
            ]
        );
        assert!(sentences(text)[0].ends_paragraph);
    }

    #[test]
    fn markup_is_not_read() {
        assert_eq!(
            texts("## The **plan**\n- first `item` in a list\n- see (https://www.example.com/a/b?x=1).\n---\n> quoted words here"),
            ["The plan", "first item in a list", "see (example.com).", "quoted words here"]
        );
    }

    #[test]
    fn nothing_to_say() {
        assert!(sentences(" \n--- *** \n").is_empty());
    }
}
