use super::case_failures;

/// OLS03014 on `_rec_name`: Odoo asserts that the field of a model exists. Each case is a class of `rec_name.py`, found
/// by its `_rec_name` line.
#[test]
fn test_rec_name_field_exists() {
    // (the `_rec_name` statement as written, then the expected code and the text it points at, if invalid)
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("_rec_name = 'title'", None),
        // the field of the model the class inherits
        ("_rec_name = \"title\"", None),
        ("_rec_name = 'missing_title'", Some(("OLS03014", "missing_title"))),
        ("_rec_name = 'display_name'", None),
        ("_rec_name = 'x_studio_name'", None),
        ("_rec_name = 'id'", None),
        ("_rec_name = REC_NAME", None),
        // as none
        ("_rec_name = ''", None),
        // the field may come from what is not known
        ("_rec_name = 'field_of_unknown_base'", None),
        ("_order = 'order_of_unknown_base'", None),
    ];
    let failures = case_failures("rec_name.py", cases);
    assert!(failures.is_empty(), "_rec_name diagnostics:\n{}", failures.join("\n"));
}
