use super::case_failures;

/// The fields a compute method sets may be declared, with that method as their `compute`, by a model the model
/// inherits: no OLS03019 for them, plain or in a tuple target. A field no compute of the method covers still is.
#[test]
fn test_inherited_computes() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("rec.rate = 1", None),
        ("(rec.rate_debit, rec.own_rate) = (2, 3)", None),
        ("rec.unrelated = 4", Some(("OLS03019", "rec.unrelated"))),
    ];
    let failures = case_failures("inherited_computes.py", cases);
    assert!(failures.is_empty(), "inherited computes:\n{}", failures.join("\n"));
}
