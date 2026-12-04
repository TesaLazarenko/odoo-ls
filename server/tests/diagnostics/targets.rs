use super::case_failures;

/// What an assignment assigns to is validated as what it assigns, a field of two models of `_inherits` is that of the
/// last one, and a record of `ir.model.data` the code creates gives its XML id.
#[test]
fn test_targets() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.env['unknown.attribute'].browse(1).name = 'a'", Some(("OLS03002", "'unknown.attribute'"))),
        ("data[self.env['unknown.subscript'].id] = 1", Some(("OLS03002", "'unknown.subscript'"))),
        ("self.env['unknown.augmented'].browse(1).name += 'a'", Some(("OLS03002", "'unknown.augmented'"))),
        ("for data[self.env['unknown.loop'].id] in self:", Some(("OLS03002", "'unknown.loop'"))),
        ("with open('a') as data[self.env['unknown.item'].id]:", Some(("OLS03002", "'unknown.item'"))),
        ("data[self.env['unknown.first'].id], data['a'] = 1, 2", Some(("OLS03002", "'unknown.first'"))),
        ("del data[self.env['unknown.deleted'].id]", Some(("OLS03002", "'unknown.deleted'"))),
        ("self.env['targets.last'].browse(1).both_id = False", None),
        ("self.both_id.need(1)", None),
        ("self.both_id.need()", Some(("OLS01007", "self.both_id.need()"))),
        ("self.env.ref('module_for_diagnostics.targets_created').name = 'a'", None),
        ("return self.env.ref('module_for_diagnostics.targets_missing')", Some(("OLS05001", "'module_for_diagnostics.targets_missing'"))),
    ];
    let failures = case_failures("targets.py", cases);
    assert!(failures.is_empty(), "targets:\n{}", failures.join("\n"));
}
