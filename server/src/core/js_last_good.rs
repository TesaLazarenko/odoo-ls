//! The last good state of a JS file (docs/work/js-impl/DESIGN-B.md, section 2).
//!
//! On a fatal error the parser returns an empty program (`ParserReturn::fatal_error`), and the records the indexes keep
//! of the file (components, later registry keys) would be replaced by nothing. The indexes keep the records of the last
//! text that gave a program instead, and move their offsets once per edit, when the broken text is applied, so that
//! every reader still sees offsets of the current text. [`relocate`] is that move.

use ruff_text_size::{TextRange, TextSize};

/// Where `range` of `previous` is in `text` by the edit alone (the old offset without `previous`), whatever stands there.
pub fn moved(previous: Option<&str>, text: &str, range: TextRange) -> TextRange {
    previous.and_then(|previous| shifted(previous, text, range)).unwrap_or(range)
}

/// Where `range` of `previous` is in `text`.
///
/// 1. The common prefix and suffix of the two texts tell what the edit left alone: a range before the change stays, one
///    after it moves by the difference of the lengths. Without `previous` (an evicted text) the old offset is tried.
/// 2. `fits(text, range)` checks the text at that place (a class name after `class `, a name between equal quotes). It
///    must not panic on a range that is not in `text`: use `get`.
/// 3. If it does not fit, the nearest occurrence of `needle` that fits (the range has the length of `needle`).
///
/// `None`: the record is not in the text any more.
pub fn relocate(previous: Option<&str>, text: &str, range: TextRange, fits: impl Fn(&str, TextRange) -> bool, needle: &str) -> Option<TextRange> {
    let candidate = moved(previous, text, range);
    if in_text(text, candidate) && fits(text, candidate) {
        return Some(candidate);
    }
    if needle.is_empty() {
        return None;
    }
    let from = range.start().to_usize();
    let mut found: Vec<usize> = text.match_indices(needle).map(|(at, _)| at).collect();
    found.sort_by_key(|at| at.abs_diff(from));
    found.into_iter()
        .filter_map(|at| Some(TextRange::at(TextSize::new(u32::try_from(at).ok()?), TextSize::new(u32::try_from(needle.len()).ok()?))))
        .find(|candidate| fits(text, *candidate))
}

fn in_text(text: &str, range: TextRange) -> bool {
    range.end().to_usize() <= text.len() && text.is_char_boundary(range.start().to_usize()) && text.is_char_boundary(range.end().to_usize())
}

/// `range` of `previous` after the edit that made `text` of it, if the edit does not touch it
fn shifted(previous: &str, text: &str, range: TextRange) -> Option<TextRange> {
    TextEdit::between(previous, text).shift(range)
}

/// What an edit left alone: the common prefix and suffix of the texts before and after it
pub struct TextEdit {
    prefix: usize,
    suffix: usize,
    old_len: usize,
    new_len: usize,
}

impl TextEdit {
    pub fn between(previous: &str, text: &str) -> Self {
        let (old, new) = (previous.as_bytes(), text.as_bytes());
        let mut prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        while !previous.is_char_boundary(prefix) {
            prefix -= 1;
        }
        let most = old.len().min(new.len()) - prefix;
        let mut suffix = old.iter().rev().zip(new.iter().rev()).take(most).take_while(|(a, b)| a == b).count();
        while suffix > 0 && !(previous.is_char_boundary(old.len() - suffix) && text.is_char_boundary(new.len() - suffix)) {
            suffix -= 1;
        }
        Self { prefix, suffix, old_len: old.len(), new_len: new.len() }
    }

    /// `range` of the text before the edit in the text after it, if the edit does not touch it
    pub fn shift(&self, range: TextRange) -> Option<TextRange> {
        if range.end().to_usize() <= self.prefix {
            return Some(range);
        }
        if range.start().to_usize() >= self.old_len - self.suffix {
            let start = range.start().to_usize() + self.new_len - self.old_len;
            return Some(TextRange::at(TextSize::new(u32::try_from(start).ok()?), range.len()));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn range_of(text: &str, needle: &str) -> TextRange {
        let at = text.find(needle).unwrap();
        TextRange::at(TextSize::new(at as u32), TextSize::of(needle))
    }

    /// The needle is at the range and not part of a longer word
    fn word(text: &str, range: TextRange, needle: &str) -> bool {
        text.get(range.start().to_usize()..range.end().to_usize()) == Some(needle)
            && !text[range.end().to_usize()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    }

    const OLD: &str = "import a;\nclass Greeting extends C {\n  setup() {}\n}\nclass Other {}\n";

    #[test]
    fn a_range_before_the_edit_stays_and_one_after_it_moves() {
        let broken = OLD.replace("setup() {}", "setup() { this.");
        let greeting = range_of(OLD, "Greeting");
        let other = range_of(OLD, "Other");
        let fits = |needle: &'static str| move |text: &str, range: TextRange| word(text, range, needle);
        assert_eq!(relocate(Some(OLD), &broken, greeting, fits("Greeting"), "Greeting"), Some(greeting));
        let moved = relocate(Some(OLD), &broken, other, fits("Other"), "Other").unwrap();
        assert_eq!(&broken[moved.start().to_usize()..moved.end().to_usize()], "Other");
        assert_eq!(moved.start().to_usize(), other.start().to_usize() + 5);
    }

    #[test]
    fn lines_added_above_with_non_ascii_text_move_the_range() {
        let edited = format!("// Привіт 日本語 😀\n{OLD}");
        let greeting = range_of(OLD, "Greeting");
        let moved = relocate(Some(OLD), &edited, greeting, |t, r| word(t, r, "Greeting"), "Greeting").unwrap();
        assert_eq!(&edited[moved.start().to_usize()..moved.end().to_usize()], "Greeting");
        assert_eq!(moved, range_of(&edited, "Greeting"));
    }

    #[test]
    fn without_the_previous_text_the_old_offset_is_tried_then_the_needle() {
        let greeting = range_of(OLD, "Greeting");
        assert_eq!(relocate(None, OLD, greeting, |t, r| word(t, r, "Greeting"), "Greeting"), Some(greeting));
        let edited = format!("// 3 lines\n// above\n//\n{OLD}");
        let moved = relocate(None, &edited, greeting, |t, r| word(t, r, "Greeting"), "Greeting").unwrap();
        assert_eq!(moved, range_of(&edited, "Greeting"));
    }

    #[test]
    fn an_edit_inside_the_name_finds_it_elsewhere_or_loses_it() {
        let edited = OLD.replace("Greeting", "Greetings");
        let greeting = range_of(OLD, "Greeting");
        // `Greeting` is a prefix of `Greetings`: it does not fit as a word
        assert_eq!(relocate(Some(OLD), &edited, greeting, |t, r| word(t, r, "Greeting"), "Greeting"), None);
        // the name is written again further down: the nearest place that fits
        let twice = format!("{edited}// class Greeting\n");
        let moved = relocate(Some(OLD), &twice, greeting, |t, r| word(t, r, "Greeting"), "Greeting").unwrap();
        assert_eq!(moved, TextRange::at(TextSize::new(twice.rfind("Greeting").unwrap() as u32), TextSize::of("Greeting")));
    }

    #[test]
    fn the_nearest_needle_that_fits_wins() {
        let text = "x Name x Name x Name x";
        let old = TextRange::at(TextSize::new(10), TextSize::of("Name"));
        let moved = relocate(None, text, old, |t, r| t.get(r.start().to_usize()..r.end().to_usize()) == Some("Name"), "Name");
        assert_eq!(moved, Some(TextRange::at(TextSize::new(9), TextSize::of("Name"))));
        // the nearest does not fit: the next one does
        let moved = relocate(None, text, old, |t, r| t.get(r.start().to_usize()..r.end().to_usize()) == Some("Name") && r.start().to_u32() != 9, "Name");
        assert_eq!(moved, Some(TextRange::at(TextSize::new(16), TextSize::of("Name"))));
    }

    #[test]
    fn nothing_that_fits_gives_none_and_a_range_outside_the_text_never_panics() {
        assert_eq!(relocate(Some(OLD), OLD, range_of(OLD, "Other"), |_, _| false, "Other"), None);
        let far = TextRange::at(TextSize::new(10_000), TextSize::new(4));
        assert_eq!(relocate(Some(OLD), "short", far, |t, r| t.get(r.start().to_usize()..r.end().to_usize()).is_some(), "x"), None);
        assert_eq!(relocate(None, "😀 text", TextRange::at(TextSize::new(1), TextSize::new(2)), |t, r| t.get(r.start().to_usize()..r.end().to_usize()).is_some(), ""), None);
    }

    #[test]
    fn a_text_cut_at_every_byte_never_panics() {
        let greeting = range_of(OLD, "Greeting");
        for cut in (0..=OLD.len()).filter(|c| OLD.is_char_boundary(*c)) {
            relocate(Some(OLD), &OLD[..cut], greeting, |t, r| word(t, r, "Greeting"), "Greeting");
            relocate(Some(&OLD[..cut]), OLD, greeting, |t, r| word(t, r, "Greeting"), "Greeting");
        }
    }
}
