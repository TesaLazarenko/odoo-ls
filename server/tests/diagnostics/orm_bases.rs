use super::case_failures;

/// The ORM bases (`BaseModel`, `Model`...) have no `_name`: called on them, the model is a record's,
/// unknown statically, so its fields are not checked. On a model, they still are.
#[test]
fn test_orm_bases() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("Model.write(record, {'unknown_base_write': 'b'})", None),
        ("self.base_returning().write({'unknown_annotated_write': 'c'})", None),
        ("self.base_returning().search([('unknown_annotated_domain', '=', 1)], order='unknown_annotated_order')", None),
        ("records.write({'unknown_narrowed_write': 'd'})", None),
        ("self.write({'unknown_own_write': 'e'})", Some(("OLS03014", "'unknown_own_write'"))),
    ];
    let failures = case_failures("orm_bases.py", cases);
    assert!(failures.is_empty(), "ORM bases:\n{}", failures.join("\n"));
}
