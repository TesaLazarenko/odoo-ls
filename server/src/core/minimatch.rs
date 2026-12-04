//! The patterns of an ESLint 8 config: those of `overrides` ([`Minimatch`]: `minimatch` 3 with `dot` and `matchBase`),
//! those of `ignorePatterns` ([`IgnorePatterns`]: the `ignore` package).

use std::cell::Cell;

/// A pattern of `files` or `excludedFiles`.
#[derive(Debug)]
pub struct Minimatch {
    /// `!pattern`: the files that do not match.
    negated: bool,
    /// The pattern with its braces expanded, each split into path segments.
    alternatives: Vec<Vec<Segment>>,
    /// A pattern without a slash is matched against the name of the file.
    match_base: bool,
}

#[derive(Debug)]
enum Segment {
    /// `**`: any number of directories.
    Globstar,
    Name(Vec<Token>),
}

#[derive(Debug)]
enum Token {
    Char(char),
    /// `?`
    Any,
    /// `*`
    Star,
    /// `[a-z]`, `[!a-z]`
    Class { negated: bool, ranges: Vec<(char, char)> },
    /// `@(a|b)`, `?(a|b)`, `+(a|b)`, `*(a|b)`, `!(a|b)`
    List { kind: char, alternatives: Vec<Vec<Token>> },
}

impl Minimatch {
    /// As ESLint reads a pattern: `./` is the directory of the config, so that the pattern is not one of a name.
    pub fn new(pattern: &str) -> Self {
        match pattern.strip_prefix("./") {
            Some(anchored) => Self::with_options(anchored, false),
            None => Self::with_options(pattern, true),
        }
    }

    fn with_options(pattern: &str, match_base: bool) -> Self {
        let pattern = pattern.trim();
        let positive = pattern.trim_start_matches('!');
        let negated = (pattern.len() - positive.len()) % 2 == 1;
        // `#` starts a comment, which nothing matches
        let alternatives = if pattern.starts_with('#') || positive.is_empty() {
            vec![]
        } else {
            expand_braces(positive).iter().map(|alternative| {
                let last = alternative.split('/').count() - 1;
                // the empty last part of `dir/` matches no file
                alternative.split('/').enumerate()
                    .filter(|(index, part)| *index == 0 || *index == last || !part.is_empty())
                    .map(|(_, part)| if part == "**" { Segment::Globstar } else { Segment::Name(parse_name(part)) })
                    .collect()
            }).collect()
        };
        Self { negated: negated && !pattern.starts_with('#'), alternatives, match_base }
    }

    /// Whether the file at `path` (segments of the path relative to the directory of the config) matches.
    pub fn matches(&self, path: &[&str]) -> bool {
        let found = self.alternatives.iter().any(|segments| {
            let path = if self.match_base && segments.len() == 1 { &path[path.len().saturating_sub(1)..] } else { path };
            match_segments(segments, path)
        });
        found != self.negated
    }
}

fn match_segments(segments: &[Segment], path: &[&str]) -> bool {
    match (segments.split_first(), path.split_first()) {
        (None, rest) => rest.is_none(),
        (Some((Segment::Globstar, [])), _) => !path.iter().any(|name| is_dots(name)) && !path.is_empty(),
        (Some((Segment::Globstar, rest)), first) => {
            match_segments(rest, path) || first.is_some_and(|(name, below)| !is_dots(name) && match_segments(segments, below))
        },
        (Some(_), None) => false,
        (Some((Segment::Name(tokens), rest)), Some((name, below))) => match_name(tokens, name) && match_segments(rest, below),
    }
}

fn is_dots(name: &str) -> bool {
    name == "." || name == ".."
}

fn match_name(tokens: &[Token], name: &str) -> bool {
    let text: Vec<char> = name.chars().collect();
    if is_dots(name) {
        return tokens.len() == text.len() && tokens.iter().all(|token| matches!(token, Token::Char('.')));
    }
    match_tokens(tokens, &text, &Cell::new(MAX_STEPS), &|rest| rest.is_empty())
}

/// A pattern of which more has to be tried (`+(a|*)b`: each way to cut the name) matches nothing.
const MAX_STEPS: u32 = 50_000;

/// Whether `tokens` match a beginning of `text` whose rest `then` accepts.
fn match_tokens(tokens: &[Token], text: &[char], steps: &Cell<u32>, then: &dyn Fn(&[char]) -> bool) -> bool {
    let Some((token, rest)) = tokens.split_first() else { return then(text) };
    if steps.get() == 0 {
        return false;
    }
    steps.set(steps.get() - 1);
    let match_tokens = |tokens: &[Token], text: &[char], then: &dyn Fn(&[char]) -> bool| match_tokens(tokens, text, steps, then);
    let star = || (0..=text.len()).any(|end| match_tokens(rest, &text[end..], then));
    match token {
        Token::Char(c) => text.first() == Some(c) && match_tokens(rest, &text[1..], then),
        Token::Any => !text.is_empty() && match_tokens(rest, &text[1..], then),
        Token::Star => star(),
        Token::Class { negated, ranges } => text.first().is_some_and(|c| ranges.iter().any(|(low, high)| (low..=high).contains(&c)) != *negated)
            && match_tokens(rest, &text[1..], then),
        Token::List { kind, alternatives } => {
            let after = |text: &[char]| match_tokens(rest, text, then);
            let one = |then: &dyn Fn(&[char]) -> bool| alternatives.iter().any(|alternative| match_tokens(alternative, text, then));
            match kind {
                '@' => one(&after),
                '?' => after(text) || one(&after),
                '!' => !one(&after) && star(),
                _ => (*kind == '*' && after(text)) || one(&|remains| {
                    after(remains) || (remains.len() < text.len() && match_tokens(tokens, remains, then))
                }),
            }
        },
    }
}

/// A segment of a pattern. A bracket that is not closed is a plain character.
fn parse_name(part: &str) -> Vec<Token> {
    let chars: Vec<char> = part.chars().collect();
    parse_tokens(&chars, true)
}

/// `lists`: `@(a|b)` is a list.
fn parse_tokens(chars: &[char], lists: bool) -> Vec<Token> {
    let mut tokens = vec![];
    let mut index = 0;
    while index < chars.len() {
        let c = chars[index];
        if lists && matches!(c, '@' | '?' | '+' | '*' | '!') && chars.get(index + 1) == Some(&'(')
            && let Some((alternatives, end)) = parse_list(chars, index + 2)
        {
            tokens.push(Token::List { kind: c, alternatives });
            index = end;
            continue;
        }
        match c {
            '\\' if index + 1 < chars.len() => {
                index += 1;
                tokens.push(Token::Char(chars[index]));
            },
            '*' => tokens.push(Token::Star),
            '?' => tokens.push(Token::Any),
            '[' => match parse_class(chars, index + 1) {
                Some((class, end)) => {
                    tokens.push(class);
                    index = end;
                    continue;
                },
                None => tokens.push(Token::Char(c)),
            },
            c => tokens.push(Token::Char(c)),
        }
        index += 1;
    }
    tokens
}

/// The alternatives of a list whose first one starts at `start`, and where the list ends.
fn parse_list(chars: &[char], start: usize) -> Option<(Vec<Vec<Token>>, usize)> {
    let (mut alternatives, mut from, mut depth, mut index) = (vec![], start, 0usize, start);
    while index < chars.len() {
        match chars[index] {
            '\\' => index += 1,
            '(' => depth += 1,
            ')' if depth > 0 => depth -= 1,
            ')' => {
                alternatives.push(parse_tokens(&chars[from..index], true));
                return Some((alternatives, index + 1));
            },
            '|' if depth == 0 => {
                alternatives.push(parse_tokens(&chars[from..index], true));
                from = index + 1;
            },
            _ => {},
        }
        index += 1;
    }
    None
}

/// The class whose characters start at `start`, and where it ends.
fn parse_class(chars: &[char], start: usize) -> Option<(Token, usize)> {
    let mut index = start;
    let negated = matches!(chars.get(index), Some('!' | '^'));
    if negated {
        index += 1;
    }
    let mut members = vec![];
    loop {
        match *chars.get(index)? {
            // the first character is one of the class
            ']' if index > start => break,
            '\\' => {
                index += 1;
                members.push((*chars.get(index)?, true));
            },
            c => members.push((c, false)),
        }
        index += 1;
    }
    let mut ranges = vec![];
    let mut member = 0;
    while member < members.len() {
        let low = members[member].0;
        if members.get(member + 1) == Some(&('-', false)) && let Some((high, _)) = members.get(member + 2) {
            ranges.push((low, *high));
            member += 3;
        } else {
            ranges.push((low, low));
            member += 1;
        }
    }
    Some((Token::Class { negated, ranges }, index + 1))
}

/// `a{b,c}` as `ab`, `ac`; `a{1..3}` as `a1`, `a2`, `a3`. Other braces are plain characters.
fn expand_braces(pattern: &str) -> Vec<String> {
    let chars: Vec<char> = pattern.chars().collect();
    let mut open = 0;
    while open < chars.len() {
        match chars[open] {
            '\\' => open += 1,
            '{' if open == 0 || chars[open - 1] != '$' => {
                if let Some((members, end)) = brace_members(&chars, open + 1) {
                    let before: String = chars[..open].iter().collect();
                    let after: String = chars[end..].iter().collect();
                    let afters = expand_braces(&after);
                    return members.iter().flat_map(|member| expand_braces(member))
                        .flat_map(|member| afters.iter().map(move |after| format!("{member}{after}")))
                        .map(|rest| format!("{before}{rest}"))
                        .take(MAX_EXPANSIONS)
                        .collect();
                }
            },
            _ => {},
        }
        open += 1;
    }
    vec![pattern.to_string()]
}

/// More alternatives of one pattern are not read.
const MAX_EXPANSIONS: usize = 10_000;

/// The members of the braces whose content starts at `start`, and where the braces end.
fn brace_members(chars: &[char], start: usize) -> Option<(Vec<String>, usize)> {
    let (mut members, mut from, mut depth, mut index) = (vec![], start, 0usize, start);
    loop {
        match *chars.get(index)? {
            '\\' => index += 1,
            '{' => depth += 1,
            '}' if depth > 0 => depth -= 1,
            '}' => break,
            ',' if depth == 0 => {
                members.push(chars[from..index].iter().collect());
                from = index + 1;
            },
            _ => {},
        }
        index += 1;
    }
    let last: String = chars[from..index].iter().collect();
    if members.is_empty() {
        members = sequence(&last)?;
    } else {
        members.push(last);
    }
    Some((members, index + 1))
}

/// `1..3`, `a..c`
fn sequence(body: &str) -> Option<Vec<String>> {
    let (low, high) = body.split_once("..")?;
    if let (Ok(low), Ok(high)) = (low.parse::<i64>(), high.parse::<i64>()) {
        let (from, to) = (low.min(high), low.max(high));
        return Some((from..=to).take(MAX_EXPANSIONS).map(|n| n.to_string()).collect());
    }
    let single = |text: &str| text.chars().next().filter(|c| text.len() == 1 && c.is_ascii_alphabetic());
    let (low, high) = (single(low)?, single(high)?);
    Some((low.min(high)..=low.max(high)).map(String::from).collect())
}

/// Patterns of files to ignore, the last one that matches decides, as the `ignore` package reads them: those of a
/// `.gitignore`, whatever the case.
#[derive(Debug, Default)]
pub struct IgnorePatterns(Vec<IgnorePattern>);

#[derive(Debug)]
struct IgnorePattern {
    /// `!pattern`: not ignored.
    negated: bool,
    /// `pattern/`: a directory.
    directory: bool,
    segments: Vec<Segment>,
}

impl IgnorePatterns {
    pub fn new<'p>(patterns: impl IntoIterator<Item = &'p str>) -> Self {
        Self(patterns.into_iter().flat_map(str::lines).filter_map(IgnorePattern::new).collect())
    }

    /// Whether the file at `path` (segments of the path relative to the directory of the patterns) is ignored: it or a
    /// directory it is in, whose files are not looked at.
    pub fn ignores(&self, path: &[&str]) -> bool {
        let path: Vec<String> = path.iter().map(|name| name.to_lowercase()).collect();
        let path: Vec<&str> = path.iter().map(String::as_str).collect();
        (1..=path.len()).any(|end| {
            let is_directory = end < path.len();
            self.0.iter().rev().find(|pattern| (is_directory || !pattern.directory) && match_ignored(&pattern.segments, &path[..end]))
                .is_some_and(|pattern| !pattern.negated)
        })
    }
}

impl IgnorePattern {
    fn new(pattern: &str) -> Option<Self> {
        let pattern = pattern.trim_start_matches('\u{feff}');
        let trimmed = pattern.trim_end();
        let pattern = if trimmed.ends_with('\\') && trimmed.len() < pattern.len() { &pattern[..trimmed.len() + 1] } else { trimmed };
        if pattern.trim().is_empty() || pattern.starts_with('#') {
            return None;
        }
        // nothing after the `!` is everything
        if pattern == "!" {
            return Some(Self { negated: true, directory: false, segments: vec![Segment::Globstar] });
        }
        let (negated, pattern) = pattern.strip_prefix('!').map_or((false, pattern), |pattern| (true, pattern));
        let directory = pattern.ends_with('/');
        let body = pattern.strip_suffix('/').unwrap_or(pattern);
        // a pattern without a slash is of any directory
        let anchored = body.contains('/');
        let body = body.strip_prefix('/').unwrap_or(body);
        let mut segments = if anchored { vec![] } else { vec![Segment::Globstar] };
        let parts: Vec<&str> = body.split('/').collect();
        for (index, &part) in parts.iter().enumerate() {
            // no path has an empty name
            if part.is_empty() {
                return None;
            }
            // one name: `/**` (those of the directory), and the second of a leading `**/**`
            let is_name = anchored && parts.len() == 1 || index == 1 && parts[0] == "**";
            segments.push(match part {
                "**" if !is_name => Segment::Globstar,
                _ => Segment::Name(parse_ignored(&part.to_lowercase().chars().collect::<Vec<char>>())?),
            });
        }
        Some(Self { negated, directory, segments })
    }
}

/// A segment of a pattern of `ignore`: a class has the characters written in it, also a leading `!` or `^`. `None` when
/// nothing matches it (an empty class, or one that is not closed).
fn parse_ignored(chars: &[char]) -> Option<Vec<Token>> {
    let mut tokens = vec![];
    let mut index = 0;
    while index < chars.len() {
        match chars[index] {
            '\\' if index + 1 < chars.len() => {
                index += 1;
                tokens.push(Token::Char(chars[index]));
            },
            '*' => tokens.push(Token::Star),
            '?' => tokens.push(Token::Any),
            '[' => {
                let end = index + chars[index..].iter().position(|c| *c == ']')?;
                let members: Vec<char> = chars[index + 1..end].iter().copied().filter(|c| *c != '\\').collect();
                let mut ranges = vec![];
                let mut member = 0;
                while member < members.len() {
                    if members.get(member + 1) == Some(&'-') && let Some(high) = members.get(member + 2) {
                        ranges.push((members[member], *high));
                        member += 3;
                    } else {
                        ranges.push((members[member], members[member]));
                        member += 1;
                    }
                }
                if ranges.is_empty() {
                    return None;
                }
                tokens.push(Token::Class { negated: false, ranges });
                index = end;
            },
            c => tokens.push(Token::Char(c)),
        }
        index += 1;
    }
    Some(tokens)
}

fn match_ignored(segments: &[Segment], path: &[&str]) -> bool {
    match (segments.split_first(), path.split_first()) {
        (None, rest) => rest.is_none(),
        // all that is in the directory, not itself
        (Some((Segment::Globstar, [])), rest) => rest.is_some(),
        (Some((Segment::Globstar, rest)), first) => match_ignored(rest, path) || first.is_some_and(|(_, below)| match_ignored(segments, below)),
        (Some(_), None) => false,
        (Some((Segment::Name(tokens), rest)), Some((name, below))) => {
            let text: Vec<char> = name.chars().collect();
            match_tokens(tokens, &text, &Cell::new(MAX_STEPS), &|rest| rest.is_empty()) && match_ignored(rest, below)
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matched<'f>(pattern: &str, files: &[&'f str]) -> Vec<&'f str> {
        let pattern = Minimatch::new(pattern);
        files.iter().copied().filter(|file| pattern.matches(&file.split('/').collect::<Vec<_>>())).collect()
    }

    /// As `new Minimatch(pattern, { dot: true, matchBase: true }).match(file)` of minimatch 3.1.2, without `matchBase`
    /// after `./`.
    #[test]
    fn test_minimatch() {
        let files = ["a.js", "b.js", ".hid.js", "sub/a.js", "sub/b.test.js", "sub/deep/a.js", "[x]/a.js", "../a.js"];
        for (pattern, expected) in [
            ("a.js", &["a.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"][..]),
            ("./a.js", &["a.js"]),
            ("./*.js", &["a.js", "b.js", ".hid.js"]),
            ("*.js", &files),
            ("sub/*.js", &["sub/a.js", "sub/b.test.js"]),
            ("sub/**", &["sub/a.js", "sub/b.test.js", "sub/deep/a.js"]),
            ("sub/**/a.js", &["sub/a.js", "sub/deep/a.js"]),
            ("**/a.js", &["a.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js"]),
            ("sub", &[]),
            ("!a.js", &["b.js", ".hid.js", "sub/b.test.js"]),
            ("!!a.js", &["a.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("!(a).js", &files),
            ("@(a|b).js", &["a.js", "b.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("+(a|b).js", &["a.js", "b.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("?(b).test.js", &["sub/b.test.js"]),
            ("*!(est).js", &files),
            ("?!(x).js", &["a.js", "b.js", ".hid.js", "sub/a.js", "sub/b.test.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("b!(*.test).js", &["b.js"]),
            ("sub/**/", &[]),
            ("*/", &[]),
            ("[!]]a.js", &[]),
            ("[!].js", &["a.js", "b.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("{sub/,}b.js", &["b.js"]),
            ("{sub/,}a.js", &["a.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("sub/{a,b.test}.js", &["sub/a.js", "sub/b.test.js"]),
            ("\\[x\\]/*.js", &["[x]/a.js"]),
            ("[ab].js", &["a.js", "b.js", "sub/a.js", "sub/deep/a.js", "[x]/a.js", "../a.js"]),
            ("[!a].js", &["b.js"]),
            ("[a", &[]),
            ("{a,b", &[]),
            ("#a.js", &[]),
            ("", &[]),
        ] {
            assert_eq!(matched(pattern, &files), expected, "{pattern}");
        }
        assert_eq!(matched("x{1..3}.js", &["x1.js", "x2.js", "x3.js", "x4.js", "x{1..3}.js"]), ["x1.js", "x2.js", "x3.js"]);
        assert_eq!(matched("{a..c}{,x}.js", &["a.js", "bx.js", "cx.js", "d.js"]), ["a.js", "bx.js", "cx.js"]);
        assert_eq!(matched("x/{a/{b,c},d}.js", &["x/a/b.js", "x/a/c.js", "x/d.js", "x/a.js"]), ["x/a/b.js", "x/a/c.js", "x/d.js"]);
        assert_eq!(matched("${a,b}.js", &["$a.js", "${a,b}.js"]), ["${a,b}.js"]);
        assert_eq!(matched("*(a|b)c", &["c", "abac", "abd"]), ["c", "abac"]);
    }

    /// A list with a `*` inside is not cut in all the ways there are.
    #[test]
    fn test_hard_pattern() {
        let start = std::time::Instant::now();
        assert!(matched("+(*|a|b)_+(*|a|b).ts", &["aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.js"]).is_empty());
        assert!(start.elapsed().as_secs() < 5);
    }

    /// As `ignore().add(patterns).ignores(file)` of `ignore` 5.3.
    #[test]
    fn test_ignore_patterns() {
        let files = ["a.js", "A.JS", "dist/keep.js", "dist/sub/b.js", "src/dist.js", "x.min.js", ".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"];
        let not_ignored = |patterns: &[&str]| -> Vec<&str> {
            let patterns = IgnorePatterns::new(patterns.iter().copied());
            files.iter().copied().filter(|file| !patterns.ignores(&file.split('/').collect::<Vec<_>>())).collect()
        };
        let without = |ignored: &[&str]| files.iter().copied().filter(|file| !ignored.contains(file)).collect::<Vec<_>>();
        for (patterns, ignored) in [
            (&["dist/", "!keep.js"][..], &["dist/keep.js", "dist/sub/b.js"][..]),
            (&["!keep.js", "dist/"], &["dist/keep.js", "dist/sub/b.js"]),
            (&["dist/*", "!dist/keep.js"], &["dist/sub/b.js"]),
            (&["dist"], &["dist/keep.js", "dist/sub/b.js"]),
            (&["/dist.js"], &[]),
            (&["a.js"], &["a.js", "A.JS", ".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"]),
            (&["*.{min,gen}.js"], &[]),
            (&["*.min.js"], &["x.min.js"]),
            (&["!*.js", ".*"], &[".dot/a.js"]),
            (&["/**/node_modules/*"], &["node_modules/m/a.js", "src/node_modules/m/a.js"]),
            (&["/**/node_modules/*", "!node_modules/m/"], &["src/node_modules/m/a.js"]),
            (&["/node_modules/"], &["node_modules/m/a.js"]),
            (&["dist/**"], &["dist/keep.js", "dist/sub/b.js"]),
            (&["**/b.js"], &["dist/sub/b.js"]),
            (&["#a.js", ""], &[]),
            (&["/"], &[]),
            (&["dist//keep.js"], &[]),
            (&["**/**/a.js"], &[".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"]),
            (&["dist/**/**/b.js"], &["dist/sub/b.js"]),
            (&["*", "!"], &[]),
            (&["*.js", "!/**"], &["dist/keep.js", "dist/sub/b.js", "src/dist.js", ".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"]),
            (&["[!a].js"], &["a.js", "A.JS", ".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"]),
            (&["[]a].js", "[a.js"], &[]),
            (&["[a-b].js"], &["a.js", "A.JS", "dist/sub/b.js", ".dot/a.js", "node_modules/m/a.js", "src/node_modules/m/a.js"]),
        ] {
            assert_eq!(not_ignored(patterns), without(ignored), "{patterns:?}");
        }
    }
}
