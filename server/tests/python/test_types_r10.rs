//! types-r10 (docs/work/types-r10/PLAN.md): T2 `type[...]` in signatures and containers, T3 starred targets,
//! T4 chained targets, T5 nested targets, T6 attribute targets. Fixtures: `type_display_gaps.py` (T2) and
//! `unpack_r10.py` (T3-T6). Every case reads the hover line `(kind) name: Type` of a target.

use std::env;
use std::path::Path;

use odoo_ls_server::core::file_mgr::FileInfoKey;
use odoo_ls_server::core::odoo::SyncOdoo;
use odoo_ls_server::core::symbols::symbol_keys::SourceFileKey;
use odoo_ls_server::threads::SessionInfo;
use odoo_ls_server::utils::PathSanitizer as _;

use crate::common;

struct Fixture {
    file_info: FileInfoKey,
    file_symbol: SourceFileKey,
    content: String,
}

fn load(session: &mut SessionInfo, name: &str) -> Fixture {
    let path = env::current_dir().unwrap().join("tests/data/python/expressions").join(name).sanitize();
    common::prepare_custom_entry_point(session, path.as_str());
    let file_info = session.file_mgr().get_file_info(&path).unwrap();
    let file_symbol = SyncOdoo::get_symbol_of_opened_file(session, Path::new(&path)).unwrap();
    Fixture { file_info, file_symbol, content: std::fs::read_to_string(&path).unwrap() }
}

/// Byte offset of the first whole-word occurrence of `word` in `text`.
fn whole_word(text: &str, word: &str) -> usize {
    text.match_indices(word)
        .find(|(at, _)| {
            let before = text[..*at].chars().next_back();
            let after = text[at + word.len()..].chars().next();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_') && !after.is_some_and(|c| c.is_alphanumeric() || c == '_')
        })
        .unwrap_or_else(|| panic!("`{word}` in `{text}`"))
        .0
}

/// The hover line of the first whole-word `word` in the first line that starts (after indentation) with `line_start`.
fn hover(session: &mut SessionInfo, fixture: &Fixture, line_start: &str, word: &str) -> String {
    let (number, text) = fixture.content.lines().enumerate().find(|(_, l)| l.trim_start().starts_with(line_start))
        .unwrap_or_else(|| panic!("a line starting with `{line_start}`"));
    let character = whole_word(text, word) as u32 + 1;
    let markdown = common::get_hover_markdown(session, fixture.file_symbol, fixture.file_info, number as u32, character).unwrap_or_default();
    markdown.lines().map(str::trim).find(|l| l.starts_with('(')).unwrap_or_default().to_string()
}

/// (line start, word, expected hover line)
type Case = (&'static str, &'static str, &'static str);

fn check(session: &mut SessionInfo, file: &str, cases: &[Case]) {
    let fixture = load(session, file);
    let failures: Vec<String> = cases.iter()
        .map(|(line, word, expected)| (line, word, expected, hover(session, &fixture, line, word)))
        .filter(|(_, _, expected, shown)| shown != *expected)
        .map(|(line, word, expected, shown)| format!("`{word}` in `{line}...`: shows `{shown}`, expected `{expected}`"))
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// T2: a class object keeps `type[...]` in signatures, unions, dict/tuple/Callable and a type variable result.
pub fn test_t2_class_objects_in_signatures(mut session: SessionInfo) {
    check(&mut session, "type_display_gaps.py", &[
        ("def sig_kinds", "sig_kinds", "(function) def sig_kinds(kinds: list[type[Item]]) -> type[Item]"),
        ("def sig_union", "sig_union", "(function) def sig_union(chosen: type[Item] | None) -> (type[Item] | None)"),
        ("def sig_dict", "sig_dict", "(function) def sig_dict(mapping: dict[str, type[Item]]) -> dict[str, type[Item]]"),
        ("def sig_tuple", "sig_tuple", "(function) def sig_tuple(pair: tuple[type[Item], int]) -> tuple[type[Item], int]"),
        ("def sig_callable", "sig_callable", "(function) def sig_callable(handler: Callable[[int, type[Item]], type[Item]]) -> Callable[[int, type[Item]], type[Item]]"),
        ("return kinds[0]", "kinds", "(parameter) kinds: list[type[Item]]"),
        ("return chosen", "chosen", "(parameter) chosen: (type[Item] | None)"),
        ("shown_wrapped_class", "shown_wrapped_class", "(variable) shown_wrapped_class: list[type[Item]]"),
        // guard: an instance stays an instance
        ("shown_wrapped_instance", "shown_wrapped_instance", "(variable) shown_wrapped_instance: list[Item]"),
    ]);
}

/// T3: targets around one star are linked by position; the star gets `list[<element type>]`.
pub fn test_t3_starred_targets(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("for t3_x", "t3_x", "(variable) t3_x: int"),
        ("for t3_x", "t3_y", "(variable) t3_y: list[int]"),
        ("t3_a, *t3_b", "t3_a", "(variable) t3_a: int"),
        ("t3_a, *t3_b", "t3_b", "(variable) t3_b: list[int]"),
        ("*t3_c, t3_d", "t3_c", "(variable) t3_c: list[int]"),
        ("*t3_c, t3_d", "t3_d", "(variable) t3_d: int"),
        ("t3_e, *t3_f, t3_g", "t3_e", "(variable) t3_e: int"),
        ("t3_e, *t3_f, t3_g", "t3_f", "(variable) t3_f: list[str | int]"),
        ("t3_e, *t3_f, t3_g", "t3_g", "(variable) t3_g: float"),
    ]);
}

/// S1: a star at the top level of a non-literal known tuple types the targets around it.
pub fn test_s1_star_of_non_literal_tuple(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("s1_a, *s1_b, s1_c", "s1_a", "(variable) s1_a: int"),
        ("s1_a, *s1_b, s1_c", "s1_b", "(variable) s1_b: list[str | bytes]"),
        ("s1_a, *s1_b, s1_c", "s1_c", "(variable) s1_c: float"),
        ("*s1_d, s1_e", "s1_d", "(variable) s1_d: list[int | str | bytes]"),
        ("*s1_d, s1_e", "s1_e", "(variable) s1_e: float"),
        ("for s1_f", "s1_f", "(variable) s1_f: int"),
        ("for s1_f", "s1_g", "(variable) s1_g: list[str | bytes]"),
        ("for s1_f", "s1_h", "(variable) s1_h: float"),
    ]);
}

/// T4: `a, b = x = 1, "s"` types every target of the chain.
pub fn test_t4_chained_targets(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("t4_a, t4_b", "t4_a", "(variable) t4_a: int"),
        ("t4_a, t4_b", "t4_b", "(variable) t4_b: str"),
        ("t4_a, t4_b", "t4_x", "(variable) t4_x: tuple[int, str]"),
        ("t4_c, t4_d", "t4_c", "(variable) t4_c: int"),
        ("t4_c, t4_d", "t4_d", "(variable) t4_d: str"),
        ("t4_c, t4_d", "t4_e", "(variable) t4_e: int"),
        ("t4_c, t4_d", "t4_f", "(variable) t4_f: str"),
    ]);
}

/// T5: nested tuple and list targets of a non-literal value are declared and typed.
pub fn test_t5_nested_targets(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("t5_a, (t5_b", "t5_a", "(variable) t5_a: int"),
        ("t5_a, (t5_b", "t5_b", "(variable) t5_b: str"),
        ("t5_a, (t5_b", "t5_c", "(variable) t5_c: float"),
        ("t5_d, [t5_e", "t5_d", "(variable) t5_d: int"),
        ("t5_d, [t5_e", "t5_e", "(variable) t5_e: str"),
        // `list[str]` has one element type for every position
        ("t5_d, [t5_e", "t5_f", "(variable) t5_f: str"),
        ("t5_g, (t5_h", "t5_h", "(variable) t5_h: str"),
        ("t5_g, (t5_h", "t5_i", "(variable) t5_i: float"),
    ]);
}

/// T6: attributes as unpacking targets (literal and non-literal values, mixed with names).
pub fn test_t6_attribute_targets(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("shown_t6_a", "shown_t6_a", "(variable) shown_t6_a: int"),
        ("shown_t6_b", "shown_t6_b", "(variable) shown_t6_b: str"),
        ("shown_t6_f", "shown_t6_f", "(variable) shown_t6_f: int"),
        ("shown_t6_g", "shown_t6_g", "(variable) shown_t6_g: str"),
        ("shown_t6_m", "shown_t6_m", "(variable) shown_t6_m: str"),
        ("shown_t6_p", "shown_t6_p", "(variable) shown_t6_p: int"),
        ("shown_t6_t", "shown_t6_t", "(variable) shown_t6_t: int"),
        ("shown_t6_w", "shown_t6_w", "(variable) shown_t6_w: str"),
        // the plain names of the mixed targets
        ("t6_n, self.t6_m", "t6_n", "(variable) t6_n: int"),
        ("self.t6_p, t6_q", "t6_q", "(variable) t6_q: str"),
        ("self.t6_t, t6_u", "t6_u", "(variable) t6_u: str"),
        ("t6_v, self.t6_w", "t6_v", "(variable) t6_v: int"),
    ]);
}

/// N1 (review Nit 1): Python evaluates the whole value tuple before assigning any target, so in
/// `self.n1_x, self.n1_y = self.n1_y, self.n1_x` the right-hand `self.n1_x` is the OLD x (`int`, from `__init__`):
/// `self.n1_y` is `int` and must not be derived from the new x (which holds the old y). `self.n1_x` keeps `int`
/// (its first declaration). A pure swap of local names, `a, b = b, a` after `a = 1; b = "s"`, flows by position:
/// the later read of `n1_a` is `str`, of `n1_b` is `int`.
pub fn test_n1_swap_reads_old_values(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("n1_shown_x", "n1_shown_x", "(variable) n1_shown_x: int"),
        ("n1_shown_y", "n1_shown_y", "(variable) n1_shown_y: int"),
        ("n1_shown_a", "n1_shown_a", "(variable) n1_shown_a: str"),
        ("n1_shown_b", "n1_shown_b", "(variable) n1_shown_b: int"),
    ]);
}

/// N2 (review Nit 2): a star or an attribute inside a nested target is declared and typed.
pub fn test_n2_starred_and_attribute_in_nested_targets(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("n2_a, (*n2_b", "n2_a", "(variable) n2_a: int"),
        ("n2_a, (*n2_b", "n2_b", "(variable) n2_b: list[str]"),
        ("n2_a, (*n2_b", "n2_c", "(variable) n2_c: float"),
        ("n2_shown_c", "n2_shown_c", "(variable) n2_shown_c: int"),
        ("n2_shown_d", "n2_shown_d", "(variable) n2_shown_d: str"),
        ("n2_shown_e", "n2_shown_e", "(variable) n2_shown_e: float"),
    ]);
}

/// R2-I1: targets after a star are typed when the value is a list or a variadic tuple (each element has the item type).
pub fn test_r2_i1_star_of_list_and_variadic_tuple(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("r1_head, *r1_mid, r1_tail", "r1_head", "(variable) r1_head: str"),
        ("r1_head, *r1_mid, r1_tail", "r1_tail", "(variable) r1_tail: str"),
        ("*r1_skip, r1_a, r1_b", "r1_a", "(variable) r1_a: int"),
        ("*r1_skip, r1_a, r1_b", "r1_b", "(variable) r1_b: int"),
        ("r1_p, r1_q, *r1_m, r1_c", "r1_c", "(variable) r1_c: int"),
        ("r1_x, *r1_y, r1_z", "r1_z", "(variable) r1_z: str"),
    ]);
}

/// R2-N1: in `x, *r, (a, b), y = t` the nested target is the element before `y`, not the one at the index counted
/// from the front.
pub fn test_r2_n1_nested_target_after_star(mut session: SessionInfo) {
    check(&mut session, "unpack_r10.py", &[
        ("n1b_x, *n1b_r", "n1b_a", "(variable) n1b_a: int"),
        ("n1b_x, *n1b_r", "n1b_b", "(variable) n1b_b: float"),
        ("n1b_x, *n1b_r", "n1b_y", "(variable) n1b_y: str"),
    ]);
}

/// R2-I2(c) (guard, green before and after the fix): `self.x, self.y = self.y, self.x`, neither declared before.
/// No type is derivable in Python semantics (each value is the other, undeclared one), so none is asserted. Only that
/// the cycle `x -> y -> x` neither hangs nor crashes the server and the hover of a later read answers, showing
/// no type or `Any`, never a concrete one.
pub fn test_r2_i2c_swap_of_undeclared_attributes(mut session: SessionInfo) {
    let fixture = load(&mut session, "unpack_r10.py");
    for word in ["c_shown_x", "c_shown_y"] {
        let shown = hover(&mut session, &fixture, word, word);
        let untyped = [format!("(variable) {word}:"), format!("(variable) {word}: Any")];
        assert!(untyped.contains(&shown), "{word} hover answers without a type, got `{shown}`");
    }
}

/// T9 (behaviour guard, green before and after the fix: the skip of `replace_narrowings` is invisible, no timing
/// test): plain assignments of other names do not drop a narrowing; an assignment to the narrowed name resets it.
pub fn test_t9_narrowing_survives_plain_assignments(mut session: SessionInfo) {
    check(&mut session, "narrowing_assign_r10.py", &[
        ("shown_narrowed", "shown_narrowed", "(variable) shown_narrowed: int"),
        ("shown_after", "shown_after", "(variable) shown_after: (int | str | None)"),
        ("shown_reset", "shown_reset", "(variable) shown_reset: str"),
        ("shown_not_none", "shown_not_none", "(variable) shown_not_none: int"),
    ]);
}

/// T8: a nested generic call `ident(ident(...))` validates in time linear in its depth (it doubled per level).
/// The bound is the validation of the same nesting of a non-generic function times 5, but at least 20 s.
#[test]
fn test_t8_nested_generic_calls_validate_fast() {
    const DEPTH: usize = 24;
    let nest = |function: &str| format!("{}1{}", format!("{function}(").repeat(DEPTH), ")".repeat(DEPTH));
    let timed = |header: &str, function: &str| {
        let temp = assert_fs::TempDir::new().unwrap();
        let path = std::fs::canonicalize(temp.path()).unwrap().join("nested.py").sanitize();
        std::fs::write(&path, format!("{header}\n\nresult = {}\n", nest(function))).unwrap();
        let (mut odoo, config) = common::setup_server(false);
        let mut session = common::create_init_session(&mut odoo, config);
        let started = std::time::Instant::now();
        common::prepare_custom_entry_point(&mut session, &path);
        let _ = common::get_diagnostics_for_path(&mut session, &path);
        started.elapsed()
    };
    let plain = timed("def ident(x: int) -> int:\n    return x", "ident");
    let generic = timed("from typing import TypeVar\n\nT = TypeVar(\"T\")\n\n\ndef ident(x: T) -> T:\n    return x", "ident");
    eprintln!("T8 timings: non-generic {plain:?}, generic {generic:?}");
    let bound = std::cmp::max(plain * 5, std::time::Duration::from_secs(20));
    assert!(generic <= bound, "nested generic call of depth {DEPTH}: validation took {generic:?}, non-generic {plain:?}, bound {bound:?}");
}
