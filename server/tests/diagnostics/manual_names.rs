use super::case_failures;

/// Models and fields named `x_...` are created in the database (`ir.model`/`ir.model.fields` in state
/// `manual`): a model or a field of a Python model that no module declares is never reported as unknown. Other
/// unknown names still are, and so is a field `x_` of a model declared in XML data (`test_xml_fields`) or one
/// declared by a module outside the dependencies (`test_auto_install_deps`).
#[test]
fn test_manual_names() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("partner_ref = fields.Char(related='x_parent_id.name')", None),
        ("manual_link_id = fields.Many2one('x_manual_model')", None),
        ("@api.depends('x_amount', 'name')", None),
        ("@api.onchange('x_flag')", None),
        ("self.create({'name': 'a', 'x_custom': 1})", None),
        ("self.env['x_custom_model'].search([('x_name', '=', 'a')])", None),
        ("self.search([('x_amount', '>', 0)], order='x_amount desc')", None),
        ("self.create({'y_unknown': 1})", Some(("OLS03014", "'y_unknown'"))),
        ("self.env['y_unknown_model'].search([])", Some(("OLS03002", "'y_unknown_model'"))),
        ("self.search([('y_amount', '>', 0)])", Some(("OLS03011", "'y_amount'"))),
        // a manual field may be added to any model with Python classes
        ("self.env['bike_parts.wheel'].write({'x_wheel_custom': 1})", None),
    ];
    let failures = case_failures("manual_names.py", cases);
    assert!(failures.is_empty(), "manual names:\n{}", failures.join("\n"));
}
