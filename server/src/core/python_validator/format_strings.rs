use ruff_python_ast::visitor::{walk_expr, Visitor};
use ruff_python_ast::{Expr, ExprBinOp, ExprCall, ExprStringLiteral, Operator};
use ruff_text_size::Ranged;

use crate::core::diagnostics::{create_diag, Diag, DiagnosticCode};
use crate::S;
use crate::threads::SessionInfo;

/// A conversion of a `%` format string that takes a value (`%%` takes none).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Placeholder {
    /// The key of `%(key)s`
    pub key: Option<String>,
    /// How many positional values it takes: one, and one for each `*` of its width and precision
    pub values: usize,
    /// Written the plain way (`%s`, `%r`, `%d`, `%(key)s`), with no flag, width nor precision and not
    /// after a digit: what a literal percent sign of a text (`100% done`) is not
    pub plain: bool,
}

/// The placeholders of the `%` format string `text`, or why Python refuses to format it.
pub(crate) fn parse_format(text: &str) -> Result<Vec<Placeholder>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut placeholders = vec![];
    let mut i = 0;
    while i < chars.len() {
        if chars[i] != '%' {
            i += 1;
            continue;
        }
        let after_digit = i > 0 && chars[i - 1].is_ascii_digit();
        i += 1;
        let mut key = None;
        if chars.get(i) == Some(&'(') {
            let start = i + 1;
            let mut depth = 1;
            i += 1;
            while i < chars.len() && depth > 0 {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            if depth > 0 {
                return Err(S!("incomplete format key"));
            }
            key = Some(chars[start..i - 1].iter().collect::<String>());
        }
        let mut plain = !after_digit;
        let mut values = usize::from(key.is_none());
        while chars.get(i).is_some_and(|c| "#0- +".contains(*c)) {
            plain = false;
            i += 1;
        }
        // the width, then the precision
        for part in 0..2 {
            if part == 1 {
                if chars.get(i) != Some(&'.') {
                    break;
                }
                plain = false;
                i += 1;
            }
            if chars.get(i) == Some(&'*') {
                plain = false;
                values += 1;
                i += 1;
            } else {
                while chars.get(i).is_some_and(char::is_ascii_digit) {
                    plain = false;
                    i += 1;
                }
            }
        }
        if chars.get(i).is_some_and(|c| "hlL".contains(*c)) {
            i += 1;
        }
        let Some(&conversion) = chars.get(i) else {
            return Err(S!("incomplete format"));
        };
        i += 1;
        if conversion == '%' {
            continue;
        }
        if !"diouxXeEfFgGcrsa".contains(conversion) {
            return Err(format!("unsupported format character '{conversion}'"));
        }
        plain &= key.is_some() || matches!(conversion, 's' | 'r' | 'd');
        placeholders.push(Placeholder { key, values, plain });
    }
    Ok(placeholders)
}

/// What formats the first arguments of a call with the `%` operator.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Formatter {
    /// `_("...", *args, **kwargs)`, `_lt(...)`, `self.env._(...)`: `source % (args or kwargs)`
    Translation,
    /// `_logger.info("...", *args)`: `msg % args`, or `msg % args[0]` for a single mapping
    Logger,
}

/// The formatter `call` is, and the index of its format string among the arguments. By name only:
/// `_` and `_lt` are the translation functions of Odoo by convention, `_logger`, `logger` and `logging`
/// the loggers.
fn formatter_of(call: &ExprCall) -> Option<(Formatter, usize)> {
    match call.func.as_ref() {
        Expr::Name(name) if matches!(name.id.as_str(), "_" | "_lt") => Some((Formatter::Translation, 0)),
        Expr::Attribute(attribute) if attribute.attr.as_str() == "_" => match attribute.value.as_ref() {
            Expr::Name(name) if name.id.as_str() == "env" => Some((Formatter::Translation, 0)),
            Expr::Attribute(env) if env.attr.as_str() == "env" => Some((Formatter::Translation, 0)),
            _ => None,
        },
        Expr::Attribute(attribute) if matches!(attribute.value.as_ref(), Expr::Name(name) if matches!(name.id.as_str(), "_logger" | "logger" | "logging")) => {
            match attribute.attr.as_str() {
                "debug" | "info" | "warning" | "warn" | "error" | "exception" | "critical" | "fatal" => Some((Formatter::Logger, 0)),
                "log" => Some((Formatter::Logger, 1)),
                _ => None,
            }
        }
        _ => None,
    }
}

pub(super) fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

/// The diagnostics of the format string of `call`, when it is a call of a translation function or of
/// a logger with a literal format string: OLS03032 for what fails at run time, OLS03033 for what is
/// formatted but not as written. A call that spreads arguments (`*args`, `**kwargs`) is not checked,
/// nor a translation without arguments: it is not formatted, and often is later (`_("%s") % value`).
fn check_call(session: &SessionInfo, call: &ExprCall, diagnostics: &mut Vec<Diag>) {
    let Some((formatter, index)) = formatter_of(call) else { return };
    let arguments = &call.arguments;
    if arguments.args.iter().any(Expr::is_starred_expr) || arguments.keywords.iter().any(|keyword| keyword.arg.is_none()) {
        return;
    }
    let Some(Expr::StringLiteral(message)) = arguments.args.get(index) else { return };
    let positional = &arguments.args[index + 1..];
    let text = message.value.to_str();
    let fails = |diagnostics: &mut Vec<Diag>, what: &str| diagnostics.extend(create_diag(session, DiagnosticCode::OLS03032, &[what], message.range()));
    let given = positional.len();
    match formatter {
        Formatter::Translation => {
            let keywords = &arguments.keywords;
            if given > 0 && !keywords.is_empty() {
                diagnostics.extend(create_diag(session, DiagnosticCode::OLS03032, &["positional and keyword arguments cannot be given together"], keywords[0].range()));
                return;
            }
            if given == 0 && keywords.is_empty() {
                return;
            }
            let placeholders = match parse_format(text) {
                Ok(placeholders) => placeholders,
                Err(error) => return fails(diagnostics, &error),
            };
            let mut keys: Vec<&str> = placeholders.iter().filter_map(|placeholder| placeholder.key.as_deref()).collect();
            keys.sort_unstable();
            keys.dedup();
            if given > 0 {
                if let Some(key) = keys.first() {
                    return fails(diagnostics, &format!("'%({key})s' takes a keyword argument, positional ones are given"));
                }
                let expected: usize = placeholders.iter().map(|placeholder| placeholder.values).sum();
                if expected != given {
                    fails(diagnostics, &format!("it takes {expected} argument{}, {given} given", plural(expected)));
                }
                return;
            }
            let names: Vec<&str> = keywords.iter().filter_map(|keyword| keyword.arg.as_ref().map(|name| name.as_str())).collect();
            for key in keys.iter().filter(|key| !names.contains(key)) {
                fails(diagnostics, &format!("no argument '{key}' for '%({key})s'"));
            }
            for keyword in keywords.iter() {
                let Some(name) = keyword.arg.as_ref() else { continue };
                if !keys.contains(&name.as_str()) {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03033, &[&format!("argument '{name}' is not used in it")], keyword.range()));
                }
            }
        }
        Formatter::Logger => {
            let placeholders = match parse_format(text) {
                Ok(placeholders) => placeholders,
                // without arguments the text is logged as it is
                Err(error) => return if given > 0 { fails(diagnostics, &error) },
            };
            if given == 0 {
                if placeholders.iter().any(|placeholder| placeholder.plain) {
                    diagnostics.extend(create_diag(session, DiagnosticCode::OLS03033, &["it has placeholders but no argument is given: it is logged as it is"], message.range()));
                }
                return;
            }
            let named = placeholders.iter().any(|placeholder| placeholder.key.is_some());
            // a single mapping is the values of the keys; so is it for a text without key (`"%s" % {...}`)
            let is_dict = |argument: &Expr| match argument {
                Expr::Dict(_) | Expr::DictComp(_) => true,
                Expr::Call(call) => matches!(call.func.as_ref(), Expr::Name(name) if name.id.as_str() == "dict"),
                _ => false,
            };
            if named {
                if given != 1 {
                    fails(diagnostics, &format!("its keys take one mapping, {given} arguments given"));
                }
                return;
            }
            let expected: usize = placeholders.iter().map(|placeholder| placeholder.values).sum();
            if expected != given && !(given == 1 && expected == 0 && is_dict(&positional[0])) {
                fails(diagnostics, &format!("it takes {expected} argument{}, {given} given", plural(expected)));
            }
        }
    }
}

/// The diagnostic of `"..." % values` and `_("...") % values`, when the values are written there.
fn check_percent(session: &SessionInfo, operation: &ExprBinOp, diagnostics: &mut Vec<Diag>) {
    if operation.op != Operator::Mod {
        return;
    }
    let message = match &*operation.left {
        Expr::StringLiteral(message) => message,
        Expr::Call(call) if matches!(formatter_of(call), Some((Formatter::Translation, _))) && call.arguments.len() == 1 => {
            let Some(Expr::StringLiteral(message)) = call.arguments.args.first() else { return };
            message
        }
        _ => return,
    };
    let mut fails = |what: &str| diagnostics.extend(create_diag(session, DiagnosticCode::OLS03032, &[what], message.range()));
    let placeholders = match parse_format(message.value.to_str()) {
        Ok(placeholders) => placeholders,
        Err(error) => return fails(&error),
    };
    let key = placeholders.iter().find_map(|placeholder| placeholder.key.as_deref());
    match (&*operation.right, key) {
        (Expr::Tuple(values), Some(key)) if !values.is_empty() => fails(&format!("'%({key})s' takes a mapping, a tuple is given")),
        (Expr::Tuple(values), None) if !values.iter().any(Expr::is_starred_expr) => {
            let expected: usize = placeholders.iter().map(|placeholder| placeholder.values).sum();
            if expected != values.len() {
                fails(&format!("it takes {expected} argument{}, {} given", plural(expected), values.len()));
            }
        }
        (Expr::Dict(dict), Some(_)) => {
            let Some(names) = dict.iter_keys().map(|key| Some(key?.as_string_literal_expr()?.value.to_str())).collect::<Option<Vec<_>>>() else { return };
            let mut missing: Vec<&str> = placeholders.iter().filter_map(|placeholder| placeholder.key.as_deref()).filter(|key| !names.contains(key)).collect();
            missing.sort_unstable();
            missing.dedup();
            for key in missing {
                fails(&format!("no argument '{key}' for '%({key})s'"));
            }
        }
        _ => {}
    }
}

/// The fields of the format string of `str.format`: how many positional values it needs, and the names. `None` when it is
/// not read (a field inside a field, a mix that Python refuses).
fn format_fields(text: &str) -> Option<(usize, Vec<String>)> {
    let (mut automatic, mut highest, mut names) = (0, 0, vec![]);
    let mut rest = text;
    while let Some(index) = rest.find(['{', '}']) {
        let tail = &rest[index + 1..];
        if tail.starts_with(&rest[index..=index]) {
            rest = &tail[1..];
            continue;
        }
        if rest[index..].starts_with('}') {
            return None;
        }
        let end = tail.find(['{', '}'])?;
        if tail[end..].starts_with('{') {
            return None;
        }
        let name = tail[..end].split(['.', '[', '!', ':']).next().unwrap_or_default();
        match name.parse::<usize>() {
            _ if name.is_empty() => automatic += 1,
            Ok(number) => highest = highest.max(number + 1),
            Err(_) => names.push(name.to_string()),
        }
        rest = &tail[end + 1..];
    }
    Some((automatic.max(highest), names))
}

/// The diagnostic of `"...".format(...)` that lacks a value.
fn check_format_method(session: &SessionInfo, call: &ExprCall, diagnostics: &mut Vec<Diag>) {
    let Expr::Attribute(method) = &*call.func else { return };
    let Expr::StringLiteral(message @ ExprStringLiteral { value, .. }) = &*method.value else { return };
    let arguments = &call.arguments;
    if method.attr.as_str() != "format"
        || arguments.args.iter().any(Expr::is_starred_expr)
        || arguments.keywords.iter().any(|keyword| keyword.arg.is_none())
    {
        return;
    }
    let Some((expected, names)) = format_fields(value.to_str()) else { return };
    let given = arguments.args.len();
    let mut fails = |what: &str| diagnostics.extend(create_diag(session, DiagnosticCode::OLS03032, &[what], message.range()));
    if expected > given {
        fails(&format!("it takes {expected} argument{}, {given} given", plural(expected)));
    }
    for name in names {
        if !arguments.keywords.iter().any(|keyword| keyword.arg.as_ref().is_some_and(|given| given.as_str() == name)) {
            fails(&format!("no argument '{name}' for '{{{name}}}'"));
        }
    }
}

/// The operands of `a + b + c`.
fn joined<'a>(expr: &'a Expr, operands: &mut Vec<&'a Expr>) {
    match expr {
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            joined(&operation.left, operands);
            joined(&operation.right, operands);
        }
        _ => operands.push(expr),
    }
}

/// Whether `expr` is `"...".format(...)`.
fn is_format_of_text(expr: &Expr) -> bool {
    matches!(expr, Expr::Call(call) if matches!(&*call.func, Expr::Attribute(method)
        if method.attr.as_str() == "format" && method.value.is_string_literal_expr()))
}

/// Why a translation of `text` is never found: its text is not the one of the source.
fn lost_translation(text: &Expr) -> Option<DiagnosticCode> {
    match text {
        Expr::FString(string) => string.value.elements().any(|element| element.is_interpolation()).then_some(DiagnosticCode::OLS03040),
        Expr::BinOp(operation) if operation.op == Operator::Mod => operation.left.is_string_literal_expr().then_some(DiagnosticCode::OLS03041),
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            let mut operands = vec![];
            joined(text, &mut operands);
            let texts = operands.iter().filter(|operand| operand.is_string_literal_expr()).count();
            (texts > 0 && texts < operands.len()).then_some(DiagnosticCode::OLS03043)
        }
        Expr::If(choice) => (choice.body.is_string_literal_expr() && choice.orelse.is_string_literal_expr()).then_some(DiagnosticCode::OLS03044),
        _ => is_format_of_text(text).then_some(DiagnosticCode::OLS03042),
    }
}

/// The name of the function or of the method that is called.
fn called_name(call: &ExprCall) -> Option<&str> {
    match &*call.func {
        Expr::Name(name) => Some(name.id.as_str()),
        Expr::Attribute(attribute) => Some(attribute.attr.as_str()),
        _ => None,
    }
}

/// What a text written in the code is made of: its literal parts, and whether a part of it is translated.
#[derive(Default)]
struct WrittenText {
    has_words: bool,
    is_translated: bool,
}

impl WrittenText {
    /// The names of `%(name)s` and `{name}` are no words.
    fn read(&mut self, text: &str) {
        let mut previous = None;
        let mut closing = None;
        let mut letters = 0;
        for c in text.chars() {
            if closing.is_some() {
                if closing == Some(c) {
                    closing = None;
                }
            } else {
                match c {
                    '(' if previous == Some('%') => closing = Some(')'),
                    '{' => closing = Some('}'),
                    _ => {}
                }
                letters = if c.is_alphabetic() { letters + 1 } else { 0 };
                self.has_words |= letters > 1;
            }
            previous = Some(c);
        }
    }
}

impl<'ast> Visitor<'ast> for WrittenText {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::StringLiteral(text) => self.read(text.value.to_str()),
            Expr::FString(string) => string.value.elements().filter_map(|element| element.as_literal()).for_each(|text| self.read(text)),
            Expr::Call(call) => self.is_translated |= matches!(called_name(call), Some("_" | "_lt")),
            _ => {}
        }
        walk_expr(self, expr);
    }
}

/// The diagnostic of `UserError("...")`: its text is written there, and no part of it is translated.
fn check_error_text(session: &SessionInfo, call: &ExprCall, diagnostics: &mut Vec<Diag>) {
    let Some(name @ ("UserError" | "ValidationError" | "AccessError" | "MissingError")) = called_name(call) else { return };
    let Some(text) = call.arguments.args.first() else { return };
    let is_written = match text {
        Expr::StringLiteral(_) | Expr::FString(_) => true,
        Expr::BinOp(operation) if operation.op == Operator::Mod => operation.left.is_string_literal_expr(),
        Expr::BinOp(operation) if operation.op == Operator::Add => {
            let mut operands = vec![];
            joined(text, &mut operands);
            operands.iter().any(|operand| matches!(operand, Expr::StringLiteral(_) | Expr::FString(_)))
        }
        _ => is_format_of_text(text),
    };
    if !is_written {
        return;
    }
    // of `"..." % values` and `"...".format(values)`, the words are those of the text
    let words = match text {
        Expr::BinOp(operation) if operation.op == Operator::Mod => &operation.left,
        Expr::Call(call) => &call.func,
        _ => text,
    };
    let (mut written, mut all) = (WrittenText::default(), WrittenText::default());
    written.visit_expr(words);
    all.visit_expr(text);
    if written.has_words && !all.is_translated {
        diagnostics.extend(create_diag(session, DiagnosticCode::OLS03045, &[name], text.range()));
    }
}

/// Where the checked expression stands.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Place {
    /// In a test, whose texts nobody translates
    pub is_test: bool,
    /// In a module of Odoo
    pub in_module: bool,
    /// Run while the file is loaded, with `_` of Odoo
    pub is_loading: bool,
}

struct FormatCalls<'a, 's> {
    session: &'a SessionInfo<'s>,
    place: Place,
    diagnostics: Vec<Diag>,
}

impl FormatCalls<'_, '_> {
    fn check_translation(&mut self, call: &ExprCall) {
        if self.place.is_test {
            return;
        }
        if self.place.in_module {
            check_error_text(self.session, call, &mut self.diagnostics);
        }
        if !matches!(formatter_of(call), Some((Formatter::Translation, _))) {
            return;
        }
        let Some(text) = call.arguments.args.first() else { return };
        if let Some(code) = lost_translation(text) {
            self.diagnostics.extend(create_diag(self.session, code, &[], text.range()));
        } else if self.place.is_loading && text.is_string_literal_expr() && matches!(&*call.func, Expr::Name(name) if name.id.as_str() == "_") {
            let lazy = if self.session.sync_odoo.version.major < 18 { "'_lt'" } else { "'LazyTranslate'" };
            self.diagnostics.extend(create_diag(self.session, DiagnosticCode::OLS03046, &[lazy], call.range()));
        }
    }
}

impl<'ast> Visitor<'ast> for FormatCalls<'_, '_> {
    fn visit_expr(&mut self, expr: &'ast Expr) {
        if let Expr::Call(call) = expr {
            check_call(self.session, call, &mut self.diagnostics);
            check_format_method(self.session, call, &mut self.diagnostics);
            self.check_translation(call);
        }
        if let Expr::BinOp(operation) = expr {
            check_percent(self.session, operation, &mut self.diagnostics);
        }
        if expr.is_lambda_expr() {
            // it runs later
            let place = self.place;
            self.place.is_loading = false;
            walk_expr(self, expr);
            self.place = place;
            return;
        }
        walk_expr(self, expr);
    }
}

/// The diagnostics of the format strings of the calls in `expr` (see `check_call`), and of the texts that are not translated.
pub(crate) fn check_format_strings(session: &SessionInfo, expr: &Expr, place: Place) -> Vec<Diag> {
    let mut visitor = FormatCalls { session, place, diagnostics: vec![] };
    visitor.visit_expr(expr);
    visitor.diagnostics
}

#[cfg(test)]
mod tests {
    use super::*;

    fn placeholder(key: Option<&str>, values: usize, plain: bool) -> Placeholder {
        Placeholder { key: key.map(str::to_string), values, plain }
    }

    #[test]
    fn placeholders_of_a_format() {
        assert_eq!(parse_format("no placeholder, 100%% sure"), Ok(vec![]));
        assert_eq!(parse_format("%s and %r"), Ok(vec![placeholder(None, 1, true), placeholder(None, 1, true)]));
        assert_eq!(parse_format("%(name)s: %(count)d"), Ok(vec![placeholder(Some("name"), 0, true), placeholder(Some("count"), 0, true)]));
        assert_eq!(parse_format("%5.2f %-10s %*d %.*f"), Ok(vec![
            placeholder(None, 1, false), placeholder(None, 1, false), placeholder(None, 2, false), placeholder(None, 2, false),
        ]));
        // the key may hold parentheses
        assert_eq!(parse_format("%(a(b))s"), Ok(vec![placeholder(Some("a(b)"), 0, true)]));
        assert_eq!(parse_format("%ld"), Ok(vec![placeholder(None, 1, true)]));
    }

    #[test]
    fn literal_percent_is_not_plain() {
        // `% a` is a conversion with the space flag for Python
        assert_eq!(parse_format("100% analytic"), Ok(vec![placeholder(None, 1, false)]));
        assert_eq!(parse_format("50%done"), Ok(vec![placeholder(None, 1, false)]));
        assert_eq!(parse_format("%f"), Ok(vec![placeholder(None, 1, false)]));
    }

    #[test]
    fn formats_python_refuses() {
        assert_eq!(parse_format("origin/%"), Err("incomplete format".to_string()));
        assert_eq!(parse_format("50%, done"), Err("unsupported format character ','".to_string()));
        assert_eq!(parse_format("%(name"), Err("incomplete format key".to_string()));
        assert_eq!(parse_format("%(name)"), Err("incomplete format".to_string()));
        assert_eq!(parse_format("$(name)s %y"), Err("unsupported format character 'y'".to_string()));
    }
}
