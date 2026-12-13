use super::case_failures;

/// Fix 88e75e05 of upstream: the values unpacked in a for loop keep the context of their evaluation, so a bound
/// method stays bound (no OLS01007 as if it lacked `self`), and a relational field is its comodel recordset.
#[test]
fn test_for_unpack_keeps_bound_methods() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("method()", None),
        ("record.helper()", None),
        ("single()", None),
        ("through_field()", None),
        ("direct()", None),
        ("bound()", None),
    ];
    let failures = case_failures("for_unpack.py", cases);
    assert!(failures.is_empty(), "for_unpack:\n{}", failures.join("\n"));
}
