use super::case_failures;

/// Domains as tuples, `*other_domain` in a domain, the fields of a record of another model in a compute method,
/// the code behind a check of `records._name`, and the code of exception handlers. The errors of the same forms are
/// still reported.
#[test]
fn test_minor_forms() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        // a field of a record of another model, not one the compute method should set
        ("line.label = 'y'", None),
        ("record.name = 'z'", Some(("OLS03019", "record.name"))),
        // `()` is the empty domain, and a tuple of leaves a domain (`normalize_domain`, `Domain()`)
        ("self.search(())", None),
        ("self.search((('name', '=', 'a'),))", None),
        // `*other_domain` gives any number of operands
        ("self.search(['|', ('name', '=', 'a'), *other_domain])", None),
        ("self.search(['|', ('name', '=', 'a')])", Some(("OLS03010", "['|', ('name', '=', 'a')]"))),
        ("self.search(('name', '=', 'a'))", Some(("OLS03006", "('name', '=', 'a')"))),
        // `records` is either model: a check of `_name` tells which one the code runs on
        ("records.search([('label', '=', 'unchecked')])", Some(("OLS03011", "'label'"))),
        ("records.search([('label', '=', 'a')])", None),
        ("records.write({'label': 'b'})", None),
        ("return records.search([('name', '=', 'a')])", None),
        ("return records._name in ('minor_forms.line',) and records.search([('label', '=', 'c')])", None),
        // the code of `except`, `else` and `finally` is checked too; `del x[k]` does not evaluate `x[k]`
        ("self.search([('unknown_in_handler', '=', 1)])", Some(("OLS03011", "'unknown_in_handler'"))),
        ("del self.env.registry['minor_forms.added']", None),
        // a string annotation is a type, not the value of a `str`
        ("return self.env[model_name]", None),
        // the method called is the override of the model, not `BaseModel.init(self)`: no OLS01009
        ("self.init(force=True)", None),
        // a key the `write` of the model takes out of the values itself
        ("self.write({'extra_key': 1})", None),
        ("self.write({'missing_key': 2})", Some(("OLS03014", "'missing_key'"))),
        // a model declared in a function is not supported, any other class is
        ("class LocalPlain:", None),
        ("class LocalModel(models.Model):", Some(("OLS03024", "LocalModel"))),
        // the parameter of a lambda given to `filtered`/`mapped` is a record of the model
        ("self.filtered(lambda rec: rec.write({'unknown_in_lambda': 1}))", Some(("OLS03014", "'unknown_in_lambda'"))),
        ("self.mapped(lambda rec: rec.write({'name': 'x'}))", None),
        // records are `Iterable` of records: `enumerate`, `sorted` give them
        ("rec.write({'unknown_enumerated': index})", Some(("OLS03014", "'unknown_enumerated'"))),
        ("sorted(self)[0].write({'name': 'x'})", None),
        // the XML ids of a file the module loads itself with `convert_file`
        ("self.env.ref('module_for_diagnostics.scenario_partner')", None),
        ("self.env.ref('module_for_diagnostics.scenario_not_loaded')", Some(("OLS05001", "'module_for_diagnostics.scenario_not_loaded'"))),
        // a check of a model known nowhere (Enterprise) guards what is unknown too, only behind it
        ("self.env['enterprise_only.model'].search([])", None),
        ("self.write({'enterprise_only_field': 1})", None),
        ("self.env['enterprise_other.model'].search([])", Some(("OLS03002", "'enterprise_other.model'"))),
    ];
    let failures = case_failures("minor_forms.py", cases);
    assert!(failures.is_empty(), "minor forms:\n{}", failures.join("\n"));
}
