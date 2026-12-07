use super::case_failures;

/// Calls on the value of a `Reference`: a call that fits one of its models is accepted; the alternatives are closed,
/// so a call that fits none of them, `BaseModel` included, is reported.
#[test]
fn test_reference_values() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.ref_id.need(1)", None),
        ("self.ref_id.need()", None),
        ("self.ref_id.browse(1, 2, 3)", Some(("OLS01007", "self.ref_id.browse(1, 2, 3)"))),
    ];
    let failures = case_failures("reference_values.py", cases);
    assert!(failures.is_empty(), "reference values:\n{}", failures.join("\n"));
}
