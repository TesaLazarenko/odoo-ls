use super::case_failures;

/// The fields used by the methods of an abstract model are added by the concrete models that inherit it: not
/// reported there when some model declares them. On a concrete model, they still are.
#[test]
fn test_abstract_fields() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("@api.depends('wheel_ids', 'total')", None),
        ("return self.search([('is_company', '=', True)])", None),
        // a field that no model declares
        ("return self.search([('no_model_has_it', '=', 'line')])", Some(("OLS03011", "'no_model_has_it'"))),
        ("@api.depends('concrete_line_ids')", Some(("OLS03014", "'concrete_line_ids'"))),
        ("return self.search([('concrete_display_type', '=', 'line')])", Some(("OLS03011", "'concrete_display_type'"))),
    ];
    let failures = case_failures("abstract_fields.py", cases);
    assert!(failures.is_empty(), "abstract fields:\n{}", failures.join("\n"));
}
