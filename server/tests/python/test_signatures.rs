//! What hover, completion, inlay hints and signature help show of the types of a signature:
//! they say what the annotations say. Fixture: `signatures.py`.

use std::env;
use std::path::Path;

use lsp_types::{
    InlayHintLabel, InlayHintParams, ParameterLabel, Position, Range, SignatureHelp, SignatureHelpParams, TextDocumentIdentifier,
    TextDocumentPositionParams, WorkDoneProgressParams,
};
use odoo_ls_server::core::file_mgr::{FileInfoKey, FileMgr};
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::features::inlay_hints::InlayHintFeature;
use odoo_ls_server::features::signature_help::SignatureHelpFeature;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

struct Fixture {
    path: String,
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions/signatures.py").sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    Fixture { path, file_info, file_symbol, content }
}

/// The position of `word` in the first line containing `line`.
fn position(fixture: &Fixture, line: &str, word: &str) -> Position {
    let (number, text) = fixture.content.lines().enumerate().find(|(_, l)| l.contains(line)).unwrap();
    Position { line: number as u32, character: text.find(word).unwrap() as u32 + 1 }
}

/// The line of the hover that describes the symbol: `(method) def ...`, `(variable) name: ...`.
fn hover(session: &mut SessionInfo, fixture: &Fixture, line: &str, word: &str) -> String {
    let at = position(fixture, line, word);
    let markdown = common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, at.line, at.character).unwrap_or_default();
    markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
}

pub fn test_hover_of_signatures(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let cases = [
        ("plain", "(method) def plain(self) -> list[str]"),
        ("nested", "(method) def nested(self) -> dict[str, list[int]]"),
        ("maybe", "(method) def maybe(self) -> (list[str] | None)"),
        ("union", "(method) def union(self) -> (int | str | None)"),
        ("boxed", "(method) def boxed(self) -> Box[int]"),
        ("callback", "(method) def callback(self) -> Callable[[int], str]"),
        ("returns_none", "(method) def returns_none(self) -> None"),
        ("no_return", "(method) def no_return(self) -> None"),
        ("plain_none", "(method) def plain_none(self) -> None"),
        // the `None` of a `return` of an unknown value says nothing
        ("unknown", "(method) def unknown(self) -> Any"),
        ("parameters", "(method) def parameters(self, plain: list[str], maybe: int | None, either: int | str, bare) -> int"),
        ("stars", "(method) def stars(self, *args: int, **kwargs: Item | None) -> None"),
        ("packed", "(method) def packed(self, *values: *Ts) -> tuple[*Ts]"),
        ("forwarded", "(method) def forwarded(self, function: Callable[P, int], *args: P.args, **kwargs: P.kwargs) -> int"),
        ("movie", "(method) def movie(self, **options: Unpack[Movie]) -> int"),
        // a type that is not understood: as the annotation says it
        ("missing", "(method) def missing(self) -> Missing"),
        ("missing_text", "(method) def missing_text(self) -> Optional[Missing]"),
        ("abstract", "(method) def abstract(self) -> Any"),
        ("aliased", "(method) def aliased(self, explicit: Explicit, single: Single, plain: Plain, uid: UserId, lost: Missing) -> Explicit"),
        ("itself", "(method) def itself(self, other: Self, *others: Self, **named: Self) -> bool"),
        ("unpacked", "(method) def unpacked(self, *pair: *tuple[int, str]) -> tuple[int, str]"),
        ("generate", "(method) def generate(self) -> Generator[int, Any, None]"),
        ("keywords", "(method) def keywords(**only: int) -> None"),
    ];
    let mut failures = vec![];
    for (name, expected) in cases {
        let shown = hover(&mut session, &fixture, &format!("def {name}("), name);
        if shown != expected {
            failures.push(format!("`{name}`: {shown}"));
        }
    }
    // a method of a list that is a `list[int]` or a plain `list`: one signature
    let shown = hover(&mut session, &fixture, "grown_list.append(1)", "append");
    if !shown.contains("int") || shown.contains("_T") {
        failures.push(format!("`grown_list.append`: {shown}"));
    }
    // a method of `Box[T]` on a `Box[int]`
    let shown = hover(&mut session, &fixture, "        box.get()", "get");
    if shown != "(method) def get(self) -> int" {
        failures.push(format!("`box.get`: {shown}"));
    }
    // the result of a call: unknown as the signature says, `None` only for a body without `return`
    for (name, expected) in [("result_unknown", "(variable) result_unknown: Any"), ("result_none", "(variable) result_none: None")] {
        let shown = hover(&mut session, &fixture, &format!("{name} = "), name);
        if shown != expected {
            failures.push(format!("`{name}`: {shown}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

pub fn test_types_of_star_parameters(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let cases = [
        ("shown_args", "(variable) shown_args: tuple[int, ...]"),
        ("shown_kwargs", "(variable) shown_kwargs: dict[str, Item | None]"),
        ("looped", "(variable) looped: int"),
        ("looked", "(variable) looked: (Item | None)"),
        ("shown_values", "(variable) shown_values: tuple[*Ts]"),
        ("shown_endless", "(variable) shown_endless: tuple[int, ...]"),
        ("shown_each", "(variable) shown_each: Shapes"),
        ("shown_named", "(variable) shown_named: dict[str, Shapes]"),
        ("shown_pair", "(variable) shown_pair: tuple[int, str]"),
        ("shown_only", "(variable) shown_only: dict[str, int]"),
        ("called_packed", "(variable) called_packed: tuple[int, str]"),
        ("called_got", "(variable) called_got: int"),
    ];
    let mut failures = vec![];
    for (name, expected) in cases {
        let shown = hover(&mut session, &fixture, &format!("{name} = "), name);
        if shown != expected {
            failures.push(format!("`{name}`: {shown}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

pub fn test_inlay_hints_show_none(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let lines = fixture.content.lines().count() as u32;
    let hints = InlayHintFeature::get(&mut session, InlayHintParams {
        text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&fixture.path) },
        range: Range { start: Position { line: 0, character: 0 }, end: Position { line: lines, character: 0 } },
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("inlay hints");
    for (name, expected) in [("called_maybe", ": list[str] | None"), ("called_union", ": int | str | None"), ("looked", ": Item | None")] {
        let line = position(&fixture, &format!("{name} = "), name).line;
        let labels: Vec<&str> = hints.iter().filter(|hint| hint.position.line == line).filter_map(|hint| match &hint.label {
            InlayHintLabel::String(label) => Some(label.as_str()),
            _ => None,
        }).collect();
        assert_eq!(labels, [expected], "the hint of `{name}`");
    }
}

/// The signature help of the call whose `(` follows `word` in the line containing `line`.
fn signature_label(session: &mut SessionInfo, fixture: &Fixture, line: &str, word: &str) -> String {
    signature_help(session, fixture, line, word).signatures[0].label.clone()
}

/// The signature help at the last character of `word` in the line containing `line`.
fn signature_help(session: &mut SessionInfo, fixture: &Fixture, line: &str, word: &str) -> SignatureHelp {
    let mut at = position(fixture, line, word);
    at.character += word.len() as u32 - 1;
    SignatureHelpFeature::get(session, SignatureHelpParams {
        context: None,
        text_document_position_params: TextDocumentPositionParams {
            text_document: TextDocumentIdentifier { uri: FileMgr::pathname2uri(&fixture.path) },
            position: at,
        },
        work_done_progress_params: WorkDoneProgressParams::default(),
    }).expect("a signature")
}

/// A default written over several lines is shown on one, without its comments (and, as any default, without the
/// parentheses around it); one of several lines of text, or a long
/// one, is cut. The offsets of the parameters are those of the text shown.
pub fn test_signature_help_of_multi_line_defaults(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let help = signature_help(&mut session, &fixture, "spread({}, joined", "last=");
    let label = &help.signatures[0].label;
    let parameters = [
        r#"opts={"first": 1, "second": [1, 2,],}"#,
        r#"joined="a" "b""#,
        r#"text="""one…"#,
        r#"flat={"x":  1}"#,
        r#"long=["aaaaaaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbbbbbb", "cccccccccccccccccccc", "dddddd…"#,
        "last=1 + 2",
        r#"smile="😀""#,
        "after=None",
    ];
    let [opts, keyword_only @ ..] = &parameters;
    assert_eq!(label, &format!("spread({opts}, *, {}) -> dict[str, int]", keyword_only.join(", ")));
    let units: Vec<u16> = label.encode_utf16().collect();
    let shown: Vec<String> = help.signatures[0].parameters.iter().flatten().map(|parameter| match parameter.label {
        ParameterLabel::LabelOffsets([start, end]) => String::from_utf16(&units[start as usize..end as usize]).unwrap(),
        ParameterLabel::Simple(ref text) => text.clone(),
    }).collect();
    assert_eq!(shown, parameters);
    assert_eq!(help.active_parameter, Some(5), "the parameter of `last=`");
}

pub fn test_signature_help_shows_the_result(mut session: SessionInfo) {
    let fixture = load(&mut session);
    // no annotation of the result: nothing is added
    let label = signature_label(&mut session, &fixture, "self.parameters([]", "parameters(");
    // the parameters as hover shows them
    assert_eq!(label, "parameters(plain: list[str], maybe: int | None, either: int | str, bare)");
    let label = signature_label(&mut session, &fixture, "called_packed = ", "packed(");
    assert_eq!(label, "packed(*values: *Ts) -> tuple[*Ts]");
}

/// An override without annotations shows the types of the method it overrides as its parameters' hover prints
/// them: in the hover of its definition and of a call, and in its signature help.
pub fn test_overrides_show_the_inherited_types(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let mut failures = vec![];
    let expected = "(method) def parameters(self, plain: list[str], maybe: int | None, either: int | str, bare) -> int";
    for line in ["def parameters(self, plain, maybe, either, bare)", "self.parameters([\"x\"]"] {
        let shown = hover(&mut session, &fixture, line, "parameters");
        if shown != expected {
            failures.push(format!("`{line}`: {shown}"));
        }
    }
    let label = signature_label(&mut session, &fixture, "self.parameters([\"x\"]", "parameters(");
    if label != "parameters(plain: list[str], maybe: int | None, either: int | str, bare)" {
        failures.push(format!("signature help: {label}"));
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

