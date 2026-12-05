use super::case_failures;

/// The parameter of a lambda given to a field is the records, also in the comprehensions of its body.
#[test]
fn test_field_lambdas() {
    // (the statement as written, then the expected code and the text it points at, if invalid)
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("name = fields.Char()", None),
        (
            "direct = fields.Char(default=lambda self: self.search([('direct_unknown', '=', 1)]) and 'x')",
            Some(("OLS03011", "'direct_unknown'")),
        ),
        (
            "comprehension = fields.Char(default=lambda self: [r.search([('comprehension_unknown', '=', 1)]) for r in self] and 'x')",
            Some(("OLS03011", "'comprehension_unknown'")),
        ),
    ];
    let failures = case_failures("field_lambdas.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
