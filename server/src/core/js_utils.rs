use oxc::diagnostics::{LabeledSpan, OxcDiagnostic};
use ruff_text_size::TextRange;

use crate::core::diagnostics::Diag;
use crate::utils::range_to_text_range;

use std::io::Read;
use std::path::Path;
use std::sync::LazyLock;
use regex::Regex;

/// The DOM collections that are live (DOM specification): they change with the document, so iterating one while the
/// loop moves or removes its items skips some of them; copying it first (`for (const n of [...el.childNodes])`) is the
/// usual way to avoid that.
const LIVE_COLLECTIONS: [&str; 21] = [
    "childNodes", "children", "classList", "relList", "attributes", "options", "selectedOptions", "rows", "cells",
    "tBodies", "elements", "labels", "forms", "images", "links", "anchors", "scripts", "embeds", "plugins", "cssRules",
    "styleSheets",
];
const LIVE_COLLECTION_CALLS: [&str; 4] = ["getElementsByTagName", "getElementsByTagNameNS", "getElementsByClassName", "getElementsByName"];

/// The text of a bracketed block starting at the `{` that `text` starts with (after spaces), its braces included.
fn block(text: &str) -> Option<&str> {
    let start = text.find(|c: char| !c.is_whitespace())?;
    if !text[start..].starts_with('{') {
        return None;
    }
    let mut depth = 0i32;
    for (i, c) in text[start..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(&text[start..start + i + 1]);
                }
            },
            _ => {},
        }
    }
    None
}

/// Whether `diag` is of one of the rules `off`, named as in ESLint (`no-console`, `import/named`).
/// Whether a comment turns off `rule` for a report at the very start of the file (`unicode-bom`), as ESLint reads it:
/// an `eslint-disable` block comment where the file starts, or an `eslint-disable-line` on the first line, of all the
/// rules or with `rule` in its list. `content` is the text of the comment, `start` where it is in `text` (oxc reads a
/// block comment from its end: a report before it is not turned off).
pub fn disables_at_start(content: &str, is_block: bool, start: u32, text: &str, rule: &str) -> bool {
    // the line breaks of JavaScript
    let is_break = |c: char| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}');
    let value = without_description(content).trim_matches(is_js_space);
    let (directive, rest) = value.split_once(is_js_space).unwrap_or((value, ""));
    let applies = match directive {
        "eslint-disable" => is_block && start == 0,
        // on the first line, and on one line
        "eslint-disable-line" => !text[..start as usize].contains(is_break) && !content.contains(is_break),
        _ => false,
    };
    // a name may be quoted (`"unicode-bom"`)
    let unquoted = |name: &str| -> String {
        let name = name.trim_matches(is_js_space);
        match name.chars().next() {
            Some(quote @ ('"' | '\'')) if name.len() >= 2 && name.ends_with(quote) => name[1..name.len() - 1].to_string(),
            _ => name.to_string(),
        }
    };
    let rules: Vec<String> = rest.split(',').map(unquoted).filter(|name| !name.is_empty()).collect();
    applies && (rules.is_empty() || rules.iter().any(|name| name == rule))
}

/// A space as `\s` and `trim()` of JavaScript read it: that of Unicode but U+0085, and the byte order mark.
fn is_js_space(c: char) -> bool {
    (c.is_whitespace() && c != '\u{85}') || c == '\u{feff}'
}

/// The text of a directive comment before its description, that ` -- ` starts (two dashes or more, between spaces).
fn without_description(value: &str) -> &str {
    let chars: Vec<(usize, char)> = value.char_indices().collect();
    for (k, &(index, c)) in chars.iter().enumerate() {
        if !is_js_space(c) {
            continue;
        }
        let dashes = chars[k + 1..].iter().take_while(|(_, c)| *c == '-').count();
        if dashes >= 2 && chars.get(k + 1 + dashes).is_some_and(|&(_, c)| is_js_space(c)) {
            return &value[..index];
        }
    }
    value
}

pub fn is_rule_off(diag: &OxcDiagnostic, off: &crate::utils::HashSet<String>) -> bool {
    let Some(rule) = diag.code.number.as_deref() else { return false };
    let scope = diag.code.scope.as_deref().unwrap_or("eslint");
    let plugin_of = |name: &str| name.trim_start_matches("eslint-plugin-").trim_start_matches('@').trim_end_matches("-eslint").to_string();
    off.iter().any(|name| match name.rsplit_once('/') {
        // the rules of typescript-eslint that extend one of ESLint run as it
        Some((plugin, name)) => name == rule && (plugin_of(plugin) == plugin_of(scope) || (plugin_of(plugin) == "typescript" && scope == "eslint")),
        None => name == rule && scope == "eslint",
    })
}

/// `unicorn/no-useless-spread` on a copy that is needed: of a live DOM collection (`[...el.childNodes]`,
/// `[...getElementsByTagName(x)]`), which changes with the document, or of what the `for…of` loop iterating the copy
/// changes itself (`for (const c of [...columns]) { columns.splice(...) }`): without the copy the loop skips items. The
/// rule cannot know either; the server does not claim the copy is useless.
pub fn copies_live_collection(diag: &OxcDiagnostic, source: &str) -> bool {
    if diag.code.number.as_deref() != Some("no-useless-spread") || !diag.message.contains("creates a new array unnecessarily") {
        return false;
    }
    let Some(label) = diag.labels.first() else {
        return false;
    };
    // the label is the `...`: the spread argument is what follows, up to the `]` or `,` that ends it
    let Some(after) = source.get(label.offset() as usize + label.len() as usize..) else {
        return false;
    };
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut end = after.len();
    let mut previous = ' ';
    for (i, c) in after.char_indices() {
        match quote {
            Some(q) => {
                if c == q && previous != '\\' {
                    quote = None;
                }
            },
            None => match c {
                '\'' | '"' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' if depth > 0 => depth -= 1,
                ']' | ')' | '}' | ',' if depth == 0 => {
                    end = i;
                    break;
                },
                _ => {},
            },
        }
        previous = c;
    }
    let mut inner = after[..end].trim();
    while let Some(unwrapped) = inner.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        inner = unwrapped.trim();
    }
    // a property (`el.childNodes`) or a method (`doc.getElementsByTagName(x)`) of a node: a variable of the same name
    // (`elements`) can be anything
    if let Some((_, last)) = inner.rsplit_once('.')
        && (LIVE_COLLECTIONS.contains(&last)
            || LIVE_COLLECTION_CALLS.iter().any(|call| last.strip_prefix(call).is_some_and(|rest| rest.starts_with('(') && rest.ends_with(')'))))
    {
        return true;
    }
    // `for (const x of [...inner]) { ... inner.splice(...) ... }`: the body of the loop changes the iterable copied
    let simple = !inner.is_empty() && inner.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$' || c == '.');
    let rest = after[end..].trim_start();
    let Some(rest) = rest.strip_prefix(']').map(str::trim_start).and_then(|r| r.strip_prefix(')')) else {
        return false;
    };
    let Some(body) = block(rest) else {
        return false;
    };
    const CHANGES: [&str; 12] = ["splice", "push", "pop", "shift", "unshift", "sort", "reverse", "fill", "copyWithin", "delete", "add", "clear"];
    simple && CHANGES.iter().any(|method| {
        let call = format!("{inner}.{method}(");
        body.match_indices(&call).any(|(i, _)| !body[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$' || c == '.'))
    })
}

/// `constructor-super` ("Expected to call `super()`") on a constructor that returns an object at its top level
/// (`return Object.assign(promise, {...})`, Odoo's `Deferred extends Promise`): a derived constructor returning an
/// object does not need `super()` (ECMAScript, [[Construct]] of a derived class); ESLint does not report it either.
pub fn constructor_returns_object(diag: &OxcDiagnostic, source: &str) -> bool {
    if diag.code.number.as_deref() != Some("constructor-super") {
        return false;
    }
    let Some(label) = diag.labels.first() else {
        return false;
    };
    let Some(after) = source.get(label.offset() as usize..) else {
        return false;
    };
    let Some(open) = after.find('{') else {
        return false;
    };
    let Some(body) = block(&after[open..]) else {
        return false;
    };
    // the `return` statements of the constructor itself (depth 1), not those of the functions it defines
    let mut depth = 0i32;
    for (i, c) in body.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            'r' if depth == 1 && body[i..].starts_with("return") && !body[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_' || c == '$') => {
                let value = body[i + "return".len()..].trim_start();
                let returns_object = !(value.starts_with(';') || value.starts_with('}') || value.starts_with("undefined")
                    || value.starts_with("null") || value.starts_with(|c: char| c.is_ascii_digit() || c == '\'' || c == '"' || c == '`'));
                if returns_object {
                    return true;
                }
            },
            _ => {},
        }
    }
    false
}

pub fn oxc_diagnostic_to_diag(diag: &OxcDiagnostic) -> Option<Diag> {
    let labels = &diag.labels;
    let first_label = labels.first()?;
    // LabeledSpan uses byte offsets
    let range_of_label = |label: &LabeledSpan| -> TextRange {
        let start = label.offset();
        let end = start + label.len();
        range_to_text_range(start..end)
    };
    let range = range_of_label(first_label);
    let message = match first_label.label() {
        Some(label) => format!("{} - {}", diag.message, label),
        None => diag.message.to_string(),
    };
    let code = if diag.code.is_some() {
        format!("oxc_{}", diag.code)
    } else {
        "oxc_syntax".to_string()
    };
    let severity = match diag.severity {
        oxc::diagnostics::Severity::Error => lsp_types::DiagnosticSeverity::ERROR,
        oxc::diagnostics::Severity::Warning => lsp_types::DiagnosticSeverity::WARNING,
        oxc::diagnostics::Severity::Advice => lsp_types::DiagnosticSeverity::INFORMATION,
    };
    let mut diagnostic = Diag::external(code, message, range, severity);
    for label in labels.iter().skip(1) {
        let Some(label_msg) = label.label() else { continue };
        let range = range_of_label(label);
        diagnostic.add_related_info(label_msg.to_string(), range);
    }
    Some(diagnostic)
}

/// Ported from `ODOO_MODULE_RE` (`odoo/tools/js_transpiler.py`) 
/// For parsing "// @odoo-module" headers in js files
static ODOO_MODULE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?x)
        ^\s*                           # starting white space
        /[*/]                          # /* or //
        .*                             # any comment in between (optional)
        @odoo-module                   # '@odoo-module' statement
        (?<ignore>\s+ignore)?          # opt-out (optional)
        (\s+alias=(?<alias>[^\s*]+))?  # alias (optional)
        (\s+default=(?<default>[\w$]+))?   # no implicit default export (optional)
        ",
    )
    .unwrap()
});

/// A JS file's `@odoo-module` header
#[derive(Debug, PartialEq)]
pub struct ModuleHeader {
    /// `ignore`: the file opts out (not importable)
    pub ignore: bool,
    /// `alias=X`: a *second* `odoo.define` name, added to the file's own path name. Both work.
    pub alias: Option<String>,
    // `default`: we don't use it
}

// More than enough to read a "@odoo-module" header in the first line
// We don't want to read a whole single-line minified lib 
const BUFFER_SIZE: usize = 256;

/// The file's "@odoo-module" header, or `None` when it has none
pub fn read_module_header(file: &Path) -> Option<ModuleHeader> {
    let mut buffer = [0u8; BUFFER_SIZE];
    let read = std::fs::File::open(file).ok()?.read(&mut buffer).ok()?;
    parse_module_header(&String::from_utf8_lossy(&buffer[..read]))
}

/// Only the first line is read, so a whole source may be handed over as well as a head.
pub(crate) fn parse_module_header(head: &str) -> Option<ModuleHeader> {
    let captures = ODOO_MODULE_RE.captures(head)?;
    Some(ModuleHeader {
        ignore: captures.name("ignore").is_some(),
        alias: captures.name("alias").map(|alias| alias.as_str().to_string()),
    })
}

/// The major version an `owl.js` declares: `const version = "2.8.4";` (Owl 2, Odoo 17-19), `var version =
/// "3.0.0-beta.1";` (Owl 3, Odoo 20).
pub fn owl_major_version(owl_js: &str) -> Option<u32> {
    let at = owl_js.find("version = \"")? + "version = \"".len();
    owl_js[at..].split('.').next()?.parse().ok()
}

/// The major version of the Owl of the `web` module at `web` (`static/lib/owl/owl.js`).
pub fn owl_major_version_of_web(web: &Path) -> Option<u32> {
    // asked for by every check of a template: the file is read again only when it changed
    type Known = (std::path::PathBuf, std::time::SystemTime, u64, Option<u32>);
    static KNOWN: std::sync::Mutex<Vec<Known>> = std::sync::Mutex::new(Vec::new());
    let owl = web.join("static/lib/owl/owl.js");
    let meta = std::fs::metadata(&owl).ok()?;
    let stamp = (meta.modified().ok(), meta.len());
    if let (Some(modified), Ok(known)) = (stamp.0, KNOWN.lock())
        && let Some((_, _, _, major)) = known.iter().find(|(path, at, len, _)| *path == owl && *at == modified && *len == stamp.1)
    {
        return *major;
    }
    let major = owl_major_version(&std::fs::read_to_string(&owl).ok()?);
    if let (Some(modified), Ok(mut known)) = (stamp.0, KNOWN.lock()) {
        known.retain(|(path, ..)| *path != owl);
        known.push((owl, modified, stamp.1, major));
    }
    major
}

/// Whether `path` is in a `lib/` directory under `static/`: `static/lib/`, or a vendored library
/// deeper down (`static/src/lib/markerclusterer.js`, `static/src/.../test/lib/mocha.js`).
pub fn is_vendored_path(path: &str) -> bool {
    path.rfind("/static/").is_some_and(|static_dir| path[static_dir + "/static".len()..].contains("/lib/"))
}

#[cfg(test)]
mod tests {
    use crate::S;
    use oxc::span::Span;

    use super::*;

    fn alias_of(head: &str) -> Option<Option<String>> {
        parse_module_header(head).map(|header| header.alias)
    }

    #[test]
    fn header_decides_whether_a_lib_file_is_importable() {
        // Verbatim headers from `web/static/lib`.
        assert_eq!(alias_of("/** @odoo-module */\nexport const a = 1;"), Some(None));
        assert_eq!(
            alias_of("/** @odoo-module alias=@odoo/hoot-dom default=false */"),
            Some(Some(S!("@odoo/hoot-dom")))
        );
        // `owl.js`: a plain bundle, so nothing may be imported from it.
        assert_eq!(alias_of("\"use strict\";\nvar owl = (() => {"), None);
        // `ODOO_MODULE_RE` ends the alias at a `*`, spaced or not.
        assert_eq!(alias_of("/** @odoo-module alias=@odoo/hoot*/"), Some(Some(S!("@odoo/hoot"))));
        // Opting out beats everything else on the line.
        assert_eq!(
            parse_module_header("// @odoo-module ignore alias=@web/nope"),
            Some(ModuleHeader { ignore: true, alias: Some(S!("@web/nope")) })
        );
    }

    fn code_of(diag: OxcDiagnostic) -> String {
        oxc_diagnostic_to_diag(&diag).unwrap().code().to_string()
    }

    #[test]
    fn oxc_diagnostics_always_carry_a_prefixed_code() {
        // Parser diags have an empty `OxcCode`, which would render as the bare `oxc_`.
        // So we call them "oxc_syntax"
        let syntax = OxcDiagnostic::error("Unexpected token").with_label(Span::new(0, 3));
        assert_eq!(code_of(syntax), "oxc_syntax");

        // Lint diags keep `scope(number)`.
        let lint = OxcDiagnostic::warn("`a` is never reassigned")
            .with_error_code("eslint", "no-const-assign")
            .with_label(Span::new(0, 3));
        assert_eq!(code_of(lint), "oxc_eslint(no-const-assign)");
    }
}
