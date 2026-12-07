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
        // an index from a `range` is an `int`: a record
        ("self[position].write({'unknown_position': 1})", Some(("OLS03014", "'unknown_position'"))),
        // `self.env[...]` is an object, not a type: `|` gives a recordset of its model
        ("(self.env['minor_forms.line'] | other).write({'unknown_united': 1})", Some(("OLS03014", "'unknown_united'"))),
        ("(other.sudo() | self.env['minor_forms.line']).write({'unknown_after': 1})", None),
        // records accumulated in branches are still of one type, and reported once
        ("self.env.ref('module_for_diagnostics.given_once')", Some(("OLS05001", "'module_for_diagnostics.given_once'"))),
        ("rec.write({'unknown_accumulated': 1})", Some(("OLS03014", "'unknown_accumulated'"))),
        ("self.search([('label', '=', 'inherited')])", None),
        // the default of a parameter is not the model it is given
        ("(records[0] | records[1]).write({'of_another_model': 1})", None),
        // the XML ids of a file the module loads itself with `convert_file`
        ("self.env.ref('module_for_diagnostics.scenario_partner')", None),
        ("self.env.ref('module_for_diagnostics.scenario_not_loaded')", Some(("OLS05001", "'module_for_diagnostics.scenario_not_loaded'"))),
        // a check of a model known nowhere (Enterprise) guards what is unknown too, only behind it
        ("self.env['enterprise_only.model'].search([])", None),
        ("self.write({'enterprise_only_field': 1})", None),
        ("self.env['enterprise_other.model'].search([])", Some(("OLS03002", "'enterprise_other.model'"))),
        // a check of a field known nowhere guards what is unknown too, only behind it; a check of a known field does not
        ("self.write({'enterprise_checked_field': 1, 'enterprise_sibling_field': 2})", None),
        ("self.write({'enterprise_unchecked_field': 1})", Some(("OLS03014", "'enterprise_unchecked_field'"))),
        ("self.write({'known_checked_field': 1})", Some(("OLS03014", "'known_checked_field'"))),
        // a module known nowhere, checked with its state: only the operand that names it counts
        ("self.env['ent_get.model'].search([])", None),
        ("self.env['ent_search.model'].search([])", None),
        ("self.env['ent_ref.model'].search([])", None),
        ("self.env['ent_domain.model'].search([])", None),
        // a check of a known module, or of no module: the strings of the check (`name`, `state`) name none
        ("self.env['ent_known_search.model'].search([])", Some(("OLS03002", "'ent_known_search.model'"))),
        ("self.env['ent_known_get.model'].search([])", Some(("OLS03002", "'ent_known_get.model'"))),
        ("self.env['ent_one_known.model'].search([])", Some(("OLS03002", "'ent_one_known.model'"))),
        ("self.env['ent_or.model'].search([])", Some(("OLS03002", "'ent_or.model'"))),
        ("self.env['ent_no_state.model'].search([])", Some(("OLS03002", "'ent_no_state.model'"))),
        ("self.env['ent_context.model'].search([])", Some(("OLS03002", "'ent_context.model'"))),
        ("self.env['ent_mapped.model'].search([])", Some(("OLS03002", "'ent_mapped.model'"))),
        ("self.env['ent_parameter.model'].search([])", Some(("OLS03002", "'ent_parameter.model'"))),
        ("self.env['ent_installed_known.model'].search([])", Some(("OLS03002", "'ent_installed_known.model'"))),
        ("self.write({'ent_known_search_field': 1})", Some(("OLS03014", "'ent_known_search_field'"))),
        // a declared record has the model it is declared with, whatever its name
        ("self.env.ref('module_for_diagnostics.constraint_shift').write({'label': 'a'})", None),
        ("self.env.ref('module_for_diagnostics.constraint_bikes_bike_declared').write({'label': 'b'})", None),
        ("self.env.ref('module_for_diagnostics.constraint_shift').write({'ent_label': 'c'})", Some(("OLS03014", "'ent_label'"))),
        // an SQL constraint is named after the table of a model
        ("self.env.ref('module_for_diagnostics.constraint_bikes_bike_uniq').write({'name': 'd'})", None),
        ("self.env.ref('module_for_diagnostics.constraint_typo')", Some(("OLS05001", "'module_for_diagnostics.constraint_typo'"))),
        ("self.env.ref('module_for_diagnostics.constraint_bikes_bike')", Some(("OLS05001", "'module_for_diagnostics.constraint_bikes_bike'"))),
        // `a and b` is `b` when true
        ("last.write({'email': 'and_last'})", None),
        ("last.search([('email', '=', 'and_last')])", None),
        ("(self.line_id and self.env['res.partner'].browse(1)).write({'email': 'and_inline'})", None),
        ("last.write({'and_unknown': 1})", Some(("OLS03014", "'and_unknown'"))),
        // an operand of `or` of an unknown type: the value may be of any
        ("given.write({'or_default': 1})", None),
        ("given.search([('or_default', '=', 1)])", None),
        ("records.write({'or_rebound': 1})", None),
        ("(self.env.context.get('rec') or self).write({'or_context': 1})", None),
        ("self.env[self.env.context.get('m') or 'minor_forms.record'].search([('or_model', '=', 1)])", None),
        ("self.env[name or 'minor_forms.record'].write({'or_named': 1})", None),
        ("(getattr(self, 'foo', None) or self).write({'or_getattr': 1})", None),
        ("(self['line_id'] or self).write({'label': 'or_item'})", None),
        // known ones, reported once
        ("(self.line_id or self.env['minor_forms.line'].browse(1)).write({'or_known': 1})", Some(("OLS03014", "'or_known'"))),
        ("(self.search([]) or self).write({'or_same': 1})", Some(("OLS03014", "'or_same'"))),
    ];
    let failures = case_failures("minor_forms.py", cases);
    assert!(failures.is_empty(), "minor forms:\n{}", failures.join("\n"));
}
