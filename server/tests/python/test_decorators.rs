//! Decorators: the name of a decorated function means what its decorators made of it, see
//! `core::decorators`. Fixture: `decorators.py`; checks of the calls: `ols01007_decorators.py`.

use crate::common;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer;
use std::env;
use std::path::Path;

fn fixture_path() -> String {
    env::current_dir().unwrap().join("tests/data/python/expressions/decorators.py").sanitize()
}

struct Fixture {
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo) -> Fixture {
    let path = fixture_path();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    Fixture { file_info, file_symbol, content: std::fs::read_to_string(&path).unwrap() }
}

/// Position of the last character of the only line of the fixture that is exactly `probe`
/// (indentation aside).
fn probe_position(fixture: &Fixture, probe: &str) -> (u32, u32) {
    let lines: Vec<(usize, &str)> = fixture.content.lines().enumerate().filter(|(_, l)| l.trim() == probe).collect();
    assert_eq!(lines.len(), 1, "probe `{probe}` must be on exactly one line of decorators.py");
    let (line, text) = lines[0];
    (line as u32, (text.len() - 1) as u32)
}

fn resolved_names(session: &mut SessionInfo, fixture: &Fixture, probe: &str) -> Vec<String> {
    let (line, character) = probe_position(fixture, probe);
    let mut names: Vec<String> = common::get_resolved_symbols_at_position(session, fixture.file_symbol, fixture.file_info, line, character)
        .into_iter()
        .map(|s| session.st().name(s).to_string())
        .collect();
    names.sort();
    names.dedup();
    names
}

fn hover(session: &mut SessionInfo, fixture: &Fixture, probe: &str) -> String {
    let (line, character) = probe_position(fixture, probe);
    common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, line, character).unwrap_or_default()
}

/// The result of calling a decorated function.
pub fn test_decorated_call_results(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let cases: &[(&str, &str, &str)] = &[
        ("a", "Item", "`def d(f: T) -> T`: the function itself"),
        ("b", "Item", "`return f`: the argument given back"),
        ("c", "Item", "pass-through wrapper: the result of the function"),
        ("d", "Item", "functools.wraps"),
        ("e", "str", "`-> Callable[[int], str]`: the result of the callable type"),
        ("f", "Item", "`-> Callable[..., Item]`"),
        ("g", "Item", "functools.cache: the result of the function"),
        ("h", "Item", "stacked decorators"),
        ("m", "Item", "decorated method through self"),
        ("cleared", "cache_clear", "attribute of the functools.cache wrapper"),
        ("wrapped", "by_ident", "decorator.decorator: gives back the function decorated"),
        ("cm", "Item", "contextmanager: `with f() as x` through `__enter__`"),
        ("rg", "Item", "an object with `__call__` as decorator"),
        ("dp", "Item", "`decorator(caller, func)`: the function decorated"),
        ("wc", "Item", "a decorator class whose `__call__` gives back `decorator(caller, method)` (Odoo 18 ormcache)"),
        ("p", "Item", "a wrapper whose result says nothing: the result of the function"),
        ("wk", "Item", "a class decorator annotated with a base class leaves the class"),
        ("called", "Item", "calling an object: the result of its `__call__`"),
        ("lw", "Item", "a wrapper not passing `*args` on as given: the result of the function"),
    ];
    let mut failures = vec![];
    for (probe, expected, case) in cases {
        let names = resolved_names(&mut session, &fixture, probe);
        if names != [*expected] {
            failures.push(format!("{case} (`{probe}`): {names:?}, expected [{expected}]"));
        }
    }
    assert!(failures.is_empty(), "wrong results:\n{}", failures.join("\n"));
}

/// Hover shows the signature of a callable type.
pub fn test_hover_shows_callable_type(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let shown = hover(&mut session, &fixture, "cb");
    assert!(shown.contains("Callable[[int], str]"), "hover: {shown}");
}

/// Hover of a decorated function shows what its decorators made of it.
pub fn test_hover_shows_decorated_value(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let shown = hover(&mut session, &fixture, "by_to_str");
    assert!(shown.contains("decorated: `Callable[[int], str]`"), "hover: {shown}");
}

/// `with` on an object of a stub without type arguments takes the receiver of `__enter__` (`-> Self`).
pub fn test_with_on_stub_object_is_known(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let shown = hover(&mut session, &fixture, "opened");
    assert!(shown.contains("opened: TextIOWrapper"), "hover: {shown}");
}

/// A forward reference in a callable type is the type it names, not the type `str`.
pub fn test_callable_forward_reference(mut session: SessionInfo) {
    let fixture = load(&mut session);
    let shown = hover(&mut session, &fixture, "fw");
    assert!(shown.contains("fw: Item"), "hover: {shown}");
}

/// The fixture is valid code: no diagnostic.
pub fn test_decorators_have_no_diagnostics(mut session: SessionInfo) {
    let path = fixture_path();
    let _ = load(&mut session);
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    assert!(diagnostics.is_empty(), "unexpected diagnostics: {:?}", diagnostics.iter().map(|d| (d.range.start.line, &d.code, &d.message)).collect::<Vec<_>>());
}


/// A descriptor instance decorating a method gives what its `__get__` gives when reached as an attribute, and
/// `name = property(fget, ...)` in a class body is a property of the getter's result.
pub fn test_descriptor_and_property_call(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/descriptor_property.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}


/// `functools.partial(f, ...)(...)` and `partialmethod` give the result of `f`.
pub fn test_partial_and_partialmethod(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/partial.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}


/// Arguments of a callable value (`Callable[[A], R]`, an object's `__call__`), of methods under
/// `lru_cache`/`singledispatchmethod`; alias of an annotated parameter, bare `@lru_cache`, `asynccontextmanager`.
pub fn test_loose_arguments_and_minor_boundaries(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/loose_arguments.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}


/// `Self` returned by a method of an external stub class is the receiver.
pub fn test_external_self_methods(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/external_self.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}


/// `NamedTuple` as a tuple of its fields, functional `NamedTuple()`/`namedtuple()`, and `TypedDict` keys.
pub fn test_namedtuple_and_typeddict(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/namedtuple_typeddict.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}


/// Calls that are right at run time and look wrong at first sight: `Concatenate`, functional named tuples, overloads
/// with literals, bound decorator objects, `match`, `type(x) is C`, `NoReturn`, `TypedDict`.
pub fn test_call_boundaries(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/call_boundaries.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}

/// Constructor arguments: explicit `__init__` and signatures synthesized from fields.
pub fn test_constructor_arguments(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/constructor_arguments.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}

/// Constructor calls that are right and look wrong: inherited fields, options, metaclasses, `__new__`, private names of
/// attrs, a class among several.
pub fn test_constructor_boundaries(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/constructor_boundaries.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
}

/// Dynamic attributes (`__getattr__`, metaclass `__getattr__`/`__call__`) give their type for hover and
/// completion only, and a base built by a call with an unknown result is not reported as not found.
pub fn test_dynamic_attributes(mut session: SessionInfo) {
    let path = env::current_dir().unwrap().join("tests/data/python/diagnostics/dynamic_attributes.py").sanitize();
    common::prepare_custom_entry_point(&mut session, path.as_str());
    let diagnostics = common::get_diagnostics_for_path(&mut session, &path);
    let expected = common::get_diagnostics_test_comments(&mut session, &path);
    common::verify_diagnostics_against_doc(&diagnostics, &expected);
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(&mut session, std::path::Path::new(&path)).unwrap();
    let content = std::fs::read_to_string(&path).unwrap();
    let lines: Vec<&str> = content.lines().collect();
    let hover_at = |session: &mut SessionInfo, line_needle: &str, word: &str, occurrence: usize| -> String {
        let (line, text) = lines.iter().enumerate().find(|(_, l)| l.contains(line_needle)).unwrap();
        let character = text.match_indices(word).nth(occurrence).unwrap().0 as u32 + 1;
        common::get_hover_markdown(session, file_symbol, file_info, line as u32, character).unwrap_or_default()
    };
    for (needle, word, occurrence, want) in [
        ("lazy.anything.m(1)", "anything", 0, "Probe"),
        ("WithMeta.dynamic", "dynamic", 0, "Probe"),
        ("made = WithMeta(1, 2, 3)", "made", 0, "Probe"),
    ] {
        let shown = hover_at(&mut session, needle, word, occurrence);
        assert!(shown.contains(want), "hover on `{needle}` should show {want}: {shown}");
    }
    // completion after `lazy.anything.` lists the members of the result of `__getattr__`
    let (line, text) = lines.iter().enumerate().find(|(_, l)| l.contains("lazy.anything.m(1)")).unwrap();
    let character = (text.find(".m(1)").unwrap() + 1) as u32;
    let items = match odoo_ls_server::features::completion::CompletionFeature::autocomplete(
        &mut session,
        file_symbol,
        file_info,
        None,
        line as u32,
        character,
    ) {
        Some(lsp_types::CompletionResponse::List(list)) => list.items.into_iter().map(|item| item.label).collect::<Vec<_>>(),
        _ => vec![],
    };
    assert!(items.contains(&"m".to_string()), "completion of `lazy.anything.`: {items:?}");
}
