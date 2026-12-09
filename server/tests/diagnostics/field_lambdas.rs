use super::case_failures;

/// The parameter of a lambda given to a field is the records, also in the comprehensions of its body; the parameter of a
/// lambda given to `filtered`, `sorted` or `mapped` in that body too.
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
        // the records of the class whose body is evaluated, its model not registered yet
        (
            "nested = fields.Char(default=lambda self: self.filtered(lambda r: r.search([('nested_unknown', '=', 1)])) and 'x')",
            Some(("OLS03011", "'nested_unknown'")),
        ),
        (
            "nested_chain = fields.Char(default=lambda self: self.search([]).sorted(lambda r: r.search([('chain_unknown', '=', 1)])) and 'x')",
            Some(("OLS03011", "'chain_unknown'")),
        ),
        (
            "nested_valid = fields.Char(default=lambda self: self.filtered(lambda r: r.search([('name', '=', 'x')])) and 'x')",
            None,
        ),
        (
            "nested_inherit = fields.Char(default=lambda self: self.mapped(lambda r: r.search([('inherit_unknown', '=', 1)])) and 'x')",
            Some(("OLS03011", "'inherit_unknown'")),
        ),
    ];
    let failures = case_failures("field_lambdas.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
