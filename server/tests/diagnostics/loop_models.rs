use super::case_failures;

/// Models declared in a loop with an f-string `_name` (`f'export.{name}'`): the server does not evaluate their
/// names, so a model of the same literal prefix is not reported as unknown. Another name still is.
#[test]
fn test_loop_models() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("integer_id = fields.Many2one('loop_models.integer')", None),
        ("self.env['loop_models.char'].search([])", None),
        ("self.env['loop_modelsx.char'].search([])", Some(("OLS03002", "'loop_modelsx.char'"))),
        // the `ir.model` record the registry makes for each of them
        ("self.env.ref('module_for_diagnostics.model_loop_models_char')", None),
        ("self.env.ref('module_for_diagnostics.model_loop_modelsx_char')", Some(("OLS05001", "'module_for_diagnostics.model_loop_modelsx_char'"))),
    ];
    let failures = case_failures("loop_models.py", cases);
    assert!(failures.is_empty(), "loop models:\n{}", failures.join("\n"));
}
