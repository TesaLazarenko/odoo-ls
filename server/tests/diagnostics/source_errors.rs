use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

/// Names that nothing defines, code that never runs, methods defined twice, values that a statement or a format string refuses.
#[test]
fn test_source_errors() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("print(flag, __name__, os)", None),
        ("print(not_defined_anywhere)", Some(("OLS01018", "not_defined_anywhere"))),
        ("print(maybe_of_python_2)", None),
        ("print([inner for inner in values])", None),
        ("print(types)", Some(("OLS01018", "types"))),
        ("print(late)", Some(("OLS01018", "late"))),
        ("print(previous)", None),
        ("return defined_below()", None),
        ("print(\"never\")", Some(("OLS02005", "print(\"never\")"))),
        ("yield", None),
        ("def lost(self):", Some(("OLS02006", "lost"))),
        ("def kept(self):", None),
        ("assert (name, \"message\")", Some(("OLS02007", "(name, \"message\")"))),
        ("assert name, \"message\"", None),
        ("one, two = 1, 2, 3", Some(("OLS01019", "1, 2, 3"))),
        ("first, *rest = 1, 2, 3", None),
        ("print(\"%s %s\" % (name,))", Some(("OLS03032", "\"%s %s\""))),
        ("print(\"%s %s\" % (name, one))", None),
        ("print(_(\"%s and %s\") % (name,))", Some(("OLS03032", "\"%s and %s\""))),
        ("print(\"%(a)s\" % {\"b\": 1})", Some(("OLS03032", "\"%(a)s\""))),
        ("print(\"{} {}\".format(name))", Some(("OLS03032", "\"{} {}\""))),
        ("print(\"{0} {0} {{}}\".format(name))", None),
        ("print(\"{key}\".format(other=two))", Some(("OLS03032", "\"{key}\""))),
        ("raise \"text\"", Some(("OLS01019", "raise \"text\""))),
        ("LIMIT: Final = 5", None),
        ("LIMIT = 6", Some(("OLS02011", "LIMIT"))),
        ("await work()", None),
        ("work()", Some(("OLS02008", "work()"))),
        ("task = work()", None),
        ("if check():", None),
        ("if check and value:", Some(("OLS02009", "check"))),
        ("return 1 if value else 2", None),
        ("def some_paths(flag) -> int:", Some(("OLS02010", "some_paths"))),
        ("def all_paths(flag) -> int:", None),
        ("def none_too(flag) -> int | None:", None),
        ("Square()", None),
        ("Shape()", Some(("OLS01019", "Shape()"))),
    ];
    let failures = case_failures_in(&mut session, "source_errors.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
