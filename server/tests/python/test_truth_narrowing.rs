//! A name that a condition finds true (`if x:`, after `if not x: return`, `if x := f():`) is neither `None` nor `False`.
//! One function per form; fixture `truth_narrowing.py`: `t1_body = thing` shows by its hover what `thing` is there.

use odoo_ls_server::threads::SessionInfo;

use crate::common;
use crate::test_none_narrowing::{check, load_file, probe};

fn check_probes(session: &mut SessionInfo, form: &str, expectations: &[(&str, &str)]) {
    let fixture = load_file(session, "truth_narrowing.py");
    let cases = expectations.iter().map(|(name, expected)| (*name, probe(session, &fixture, name), *expected)).collect();
    check(form, cases);
}

/// 1: a branch where the name is true; one where it is false tells no type (`0`, `''` and `[]` are false too).
pub fn test_truth_if(mut session: SessionInfo) {
    check_probes(&mut session, "1 if x", &[
        ("t1_body", "Item"), ("t1_else", "Item | None"), ("t1_after", "Item | None"), ("t1_elif", "Item"),
    ]);
}

/// 2: after `if not x:` with a body that leaves, in its `else`, after `assert x`.
pub fn test_truth_early_exit(mut session: SessionInfo) {
    check_probes(&mut session, "2 early exit", &[
        ("t2_not_body", "Item | None"), ("t2_return", "Item"), ("t2_continue", "Item"), ("t2_assert", "Item"),
        ("t2_not_else", "Item"),
    ]);
}

/// 3: the name that the condition binds, also for `is not None` and `isinstance`. The value it had before (`found = 5`)
/// is not taken for it.
pub fn test_truth_of_a_bound_name(mut session: SessionInfo) {
    check_probes(&mut session, "3 x := value", &[
        ("t3_body", "Item"), ("t3_else", "Item | None"), ("t3_after", "Item | None"), ("t3_while", "Item"),
        ("t3_not", "Item"), ("t3_not_none", "Item"), ("t3_isinstance", "Sub"), ("t3_rebound", "Item"),
        ("t3_twice", "Item"),
    ]);
    // the body is built before the test that binds the name: not narrowed, and never the `int` from before
    check_probes(&mut session, "3 conditional expression", &[("t3_conditional", "Item | None")]);
}

/// 4: `and`, `or`, `not`, a conditional expression.
pub fn test_truth_of_operands(mut session: SessionInfo) {
    check_probes(&mut session, "4 operands", &[
        ("t4_conditional", "Item"), ("t4_first", "Item"), ("t4_second", "Item"), ("t4_after", "Item"),
        ("t4_after_other", "Item"), ("t4_or_body", "Item | None"), ("t4_not_not", "Item"),
    ]);
}

/// 5: the literal `False`: declared, returned by a function without an annotation, kept in a local name of it, an item of
/// a tuple, the other branch of a conditional expression.
pub fn test_truth_of_false(mut session: SessionInfo) {
    check_probes(&mut session, "5 False", &[
        ("t5_before", "int | bool"), ("t5_annotated", "Item"), ("t5_number", "int"), ("t5_local", "Item"),
        ("t5_indexed", "int"), ("t5_ternary", "int"), ("t5_after", "int"),
    ]);
}

/// 6: a `bool` that may be `True` stays, in any order of the values, also as an item of a tuple.
pub fn test_truth_keeps_bool(mut session: SessionInfo) {
    check_probes(&mut session, "6 bool", &[
        ("t6_declared", "Item | bool"), ("t6_both", "bool"), ("t6_third", "bool | int"), ("t6_flag", "bool"),
        ("t6_only_false", "bool"), ("t6_pair_flag", "bool"), ("t6_pair_number", "int"), ("t6_ternary", "bool"),
    ]);
}

/// 7: `isinstance` tells more than the truth of the name.
pub fn test_truth_with_isinstance(mut session: SessionInfo) {
    check_probes(&mut session, "7 isinstance", &[
        ("t7_isinstance_first", "Sub"), ("t7_truth_first", "Sub"), ("t7_not_isinstance", "Item"),
    ]);
}

/// 8: a value of an unknown type stays unknown; a default is all that is known of a parameter.
pub fn test_truth_of_unknown(mut session: SessionInfo) {
    check_probes(&mut session, "8 unknown", &[("t8_unknown", "Any"), ("t8_default", "None"), ("t8_default_flag", "bool")]);
}

/// 9: GUARD, an attribute is not narrowed: its value may be known by its default only (`active = False` in a class).
pub fn test_truth_of_an_attribute(mut session: SessionInfo) {
    check_probes(&mut session, "9 attribute", &[("t9_attribute", "Item | None")]);
}

/// 10: go to definition on the narrowed name reaches its assignment.
pub fn test_truth_go_to_definition(mut session: SessionInfo) {
    let fixture = load_file(&mut session, "truth_narrowing.py");
    let line_of = |start: &str, from: usize| {
        fixture.content.lines().enumerate().skip(from).find(|(_, l)| l.trim_start().starts_with(start)).unwrap()
    };
    let (line, text) = line_of("t10_definition = thing", 0);
    let character = text.find("thing").unwrap() as u32 + 1;
    let links = common::get_definition_locs(&mut session, fixture.file_symbol, fixture.file_info, line as u32, character);
    let (function, _) = line_of("def case_10", 0);
    let (assignment, _) = line_of("thing = maybe()", function);
    let lines: Vec<u32> = links.iter().map(|l| l.target_selection_range.start.line).collect();
    assert_eq!(lines, vec![assignment as u32], "reaches these lines");
}

/// 11: the item of the one type that is left is known as that of the union was.
pub fn test_truth_then_item(mut session: SessionInfo) {
    check_probes(&mut session, "11 item", &[
        ("t11_text", "str"), ("t11_data", "int"), ("t11_slice", "bytes"), ("t11_not_none", "int"),
    ]);
}

/// 12: after `if not (x and y):` with a body that leaves; one of the values that an attribute may have.
pub fn test_truth_of_all_and_of_a_part(mut session: SessionInfo) {
    check_probes(&mut session, "12 not (x and y), a part of the values", &[
        ("t12_and", "Item"), ("t12_not_none", "Item"), ("t12_before", "None | str"), ("t12_label", "str"),
    ]);
}
