use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

/// Test OLS03031: a value Odoo cannot store in a field, on an assignment to a field of records, in the
/// values given to `create`, `write`... and set in the values of an override of them. Each case is a
/// statement of `value_types.py`, found by its line.
#[test]
fn test_ols03031_value_types() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    // `BaseModel` annotates the values of its methods from 18.0
    let annotated = session.sync_odoo.version >= (18, 0);
    // before 18.0, a company dependent field has no column
    let in_company_columns = session.sync_odoo.version >= (18, 0);
    // from 20.0, `new` refuses what is falsy too in an x2many, but `False` and `None`
    let strict_new = session.sync_odoo.version >= (20, 0);
    let refused = |value: &'static str| Some(("OLS03031", value));
    let inherited = |value: &'static str| if annotated { refused(value) } else { None };
    let refused_by_new = |value: &'static str| if strict_new { refused(value) } else { None };
    let company_column = |value: &'static str| if in_company_columns { refused(value) } else { None };
    // `create` takes one dict of values up to 18.0 with `@api.model` and `@api.model_create_single`, the
    // list of them from 19.0 with `@api.model` (`api.model_create_single` is gone from 19.0)
    let list_by_model = session.sync_odoo.version >= (19, 0);
    let in_list = |value: &'static str| if list_by_model { refused(value) } else { None };
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("records.sequence = \"dfgh\"", refused("\"dfgh\"")),
        // a string of digits, or of unknown content, may be a number
        ("self.sequence = \"12\"", None),
        ("self.sequence = text", None),
        ("self.sequence = unknown", None),
        ("self.sequence = {'id': 1}", None),
        ("self.sequence = [1]", refused("[1]")),
        ("self.sequence = []", None),
        ("self.sequence = date.today()", refused("date.today()")),
        // `int(record)` is its id
        ("self.sequence = self", None),
        ("self.sequence = \"a\" if flag else 1", None),
        ("self.amount = \"1.5\"", None),
        ("self.amount = \"much\"", refused("\"much\"")),
        // records have no `__float__`
        ("self.price = self", refused("self")),
        // texts and booleans take anything
        ("self.name = 5", None),
        ("self.active = \"yes\"", None),
        ("self.day = \"2024-01-31\"", None),
        ("self.day = \"31/01/2024\"", refused("\"31/01/2024\"")),
        ("self.day = False", None),
        ("self.day = 5", refused("5")),
        ("self.day = datetime.now()", None),
        ("self.moment = \"2024-01-31T10:00:00\"", refused("\"2024-01-31T10:00:00\"")),
        ("self.moment = date.today()", None),
        ("self.parent_id = self.id", None),
        ("self.parent_id = \"x\"", refused("\"x\"")),
        ("self.parent_id = text", refused("text")),
        ("self.parent_id = \"\"", None),
        ("self.parent_id = items", refused("items")),
        // a `bool` of unknown value is often the `False` of "no value"
        ("self.parent_id = flag", None),
        ("self.parent_id = True", refused("True")),
        ("self.parent_id = self.env['value_types.other']", refused("self.env['value_types.other']")),
        ("self.parent_id = self.env['value_types.record']", None),
        ("self.parent_id = text if flag else self.name", refused("text if flag else self.name")),
        ("self.mixed_id = self.env['value_types.other']", refused("self.env['value_types.other']")),
        // records of an abstract model are of the model that inherits it
        ("record.other_id = self", None),
        ("self.line_ids = 5", refused("5")),
        ("self.line_ids = number", refused("number")),
        ("self.line_ids = \"\"", refused("\"\"")),
        ("self.line_ids = False", None),
        ("self.line_ids = [(5, 0, 0)]", None),
        ("self.line_ids = self", None),
        ("self.tag_ids = self", refused("self")),
        // a field class with a conversion of its own
        ("self.code = \"checked\"", None),
        ("self.counter = \"plain\"", refused("\"plain\"")),
        ("self.not_a_field = \"x\"", None),
        ("self.env['value_types.other'].other_name = 5", None),
        ("self.sequence, self.name = \"pair\", \"x\"", refused("\"pair\"")),
        ("self.parent_id = empty", None),
        ("unknown.sequence = \"x\"", None),
        // `%d` takes a space before a digit, `%m` does not; there is no second 60
        ("self.day = \"2024-01- 5\"", None),
        ("self.day = \"2024- 1-31\"", refused("\"2024- 1-31\"")),
        ("self.moment = \"2024-01- 5 10:00:59\"", None),
        ("self.moment = \"2024-01-31 10:00:60\"", refused("\"2024-01-31 10:00:60\"")),
        // Python reads the digits of other scripts
        ("self.sequence = \"\\u0661\\u0662\"", None),
        ("self.amount = \"\\u0661\\u0662\"", None),
        ("self.day = \"\\uff12\\uff10\\uff12\\uff14-01-05\"", None),
        ("self.moment = \"2024-01-05 1\\u0665:00:00\"", None),
        ("self.parent_id = \"raised\"", None),
        // the values given to the methods of the ORM
        ("self.write({'sequence': \"written\"})", refused("\"written\"")),
        ("self.create([{'sequence': 'created'}])", refused("'created'")),
        ("self.create({'name': 'x', 'day': 'today'})", refused("'today'")),
        ("self.copy({'amount': 'copied'})", refused("'copied'")),
        ("self.update({'parent_id': 'updated'})", refused("'updated'")),
        ("self.new({'line_ids': False})", None),
        // `new` only fills the cache, which takes what is falsy before 20.0
        ("self.new({'line_ids': \"\"})", refused_by_new("\"\"")),
        ("self.new({'tag_ids': 0})", refused_by_new("0")),
        ("self.new({'tag_ids': {}})", refused_by_new("{}")),
        ("self.new({'tag_ids': []})", None),
        ("self.new({'tag_ids': None})", None),
        // a column does not take the dict whose `id` the cache takes
        ("self.create({'sequence': {'id': 1}})", refused("{'id': 1}")),
        ("self.create({'sequence': {}})", None),
        ("self.copy({'sequence': {'id': 2}})", refused("{'id': 2}")),
        // `copy_data` only builds a dict
        ("self.copy_data({'sequence': {'id': 3}})", None),
        ("self.write({'sequence': {'id': 4}})", None),
        ("self.new({'sequence': {'id': 5}})", None),
        // a computed field may have no column
        ("self.create({'total': {'id': 6}})", None),
        ("self.create({'total': 'computed'})", refused("'computed'")),
        ("self.create({'unstored': {'id': 9}})", None),
        ("self.create({'only_inverse': {'id': 10}})", None),
        ("self.create({'lambda_computed': {'id': 11}})", None),
        ("self.create({'function_computed': {'id': 12}})", None),
        ("self.create({'stored_computed': {'id': 13}})", refused("{'id': 13}")),
        ("self.create({'maybe_stored': {'id': 14}})", None),
        ("self.create({'any_arguments': {'id': 15}})", None),
        ("self.create({'per_company': {'id': 16}})", None),
        ("self.create({'per_company_stored': {'id': 17}})", company_column("{'id': 17}")),
        ("self.create({'serialized': {'id': 18}})", None),
        // a field class of its own, and a field of which the arguments are not known
        ("self.create({'own_class': {'id': 19}})", None),
        ("self.create({'from_factory': {'id': 20}})", None),
        ("self.create({'unstored': 'not stored'})", refused("'not stored'")),
        ("self.write({'line_ids': \"\"})", refused("\"\"")),
        // nor does `new` check the model of records
        ("self.new({'parent_id': self.env['value_types.other']})", None),
        ("self.new({'tag_ids': self})", None),
        ("self.new({'price': self})", refused("self")),
        (
            "self.write({'parent_id': self.env['value_types.other']})",
            refused("self.env['value_types.other']"),
        ),
        ("self.env['value_types.other'].write({'other_name': 'x'})", None),
        ("self.write({'parent_id': other.id, 'sequence': other})", None),
        ("self.write(vals={'moment': 'by keyword'})", refused("'by keyword'")),
        ("self.write({'parent_id': True})", None),
        // the values of an override, typed from the overridden method
        ("vals[\"sequence\"] = \"sdf\"", inherited("\"sdf\"")),
        ("vals[\"name\"] = \"sdf\"", None),
        ("vals[\"unknown_key\"] = \"sdf\"", None),
        ("vals.update({'amount': 'merged'})", inherited("'merged'")),
        ("vals.update(day='keyword')", inherited("'keyword'")),
        ("vals.setdefault('moment', 'default')", inherited("'default'")),
        (
            "first = vals.setdefault('sequence', 'assigned')",
            inherited("'assigned'"),
        ),
        (
            "second: object = vals.setdefault('sequence', 'annotated assignment')",
            inherited("'annotated assignment'"),
        ),
        ("return vals.update(sequence='returned')", inherited("'returned'")),
        (
            "vals['sequence'], vals['name'] = ['from a list', 'x']",
            inherited("'from a list'"),
        ),
        (
            "[vals['amount'], vals['name']] = 'into a list', 'x'",
            inherited("'into a list'"),
        ),
        // which value a target is given is not told past a starred one
        ("vals['sequence'], *others = 'before a star', 1", None),
        ("vals['parent_id'] = 'looped'", inherited("'looped'")),
        ("vals_list[0]['sequence'] = 'first'", inherited("'first'")),
        ("vals_list[0]['sequence'] = {'id': 7}", inherited("{'id': 7}")),
        ("vals[\"sequence\"] = {'id': 8}", None),
        ("default['sequence'] = 'duplicated'", inherited("'duplicated'")),
        ("vals[\"other_count\"] = \"annotated\"", refused("\"annotated\"")),
        // an annotation of its own that does not name `ValuesType`
        ("default[\"other_count\"] = \"own dict\"", None),
        // bound to what another method returns
        ("vals[\"sequence\"] = \"rebound\"", None),
        // the elements of a list bound to what another method returns
        ("vals['other_count'] = 'relisted'", None),
        // redefined by what may be a field of any kind
        ("self.by_import = \"redefined by an import\"", None),
        ("self.by_call = \"redefined by a call\"", None),
        ("self.by_any = \"redefined by anything\"", None),
        ("self.by_object = \"redefined by an object\"", None),
        ("self.write({'by_import': 'written over an import'})", None),
        ("self.by_import = \"delegated to an import\"", None),
        // Odoo sets the field over what is no field
        ("self.under_method = \"under a method\"", refused("\"under a method\"")),
        ("self.under_constant = \"under a constant\"", refused("\"under a constant\"")),
        ("self.under_none = \"under none\"", refused("\"under none\"")),
        ("self.under_class = \"under a class\"", refused("\"under a class\"")),
        (
            "self.under_constant = \"delegated under a constant\"",
            refused("\"delegated under a constant\""),
        ),
        // a `Reference` may hold a record of any model (`BaseModel`), not only the selected ones
        ("self.parent_id = self.ref_value", None),
        ("self.create({'parent_id': self.ref_value})", None),
        // the type of a literal item still counts in the values
        ("self.create({'parent_id': literal_items[0]})", refused("literal_items[0]")),
        // not a method of the ORM, nor a model
        ("vals[\"sequence\"] = \"other method\"", None),
        ("vals[\"sequence\"] = \"plain class\"", None),
        // `create` decorated with `@api.model`: one dict up to 18.0, a list from 19.0
        ("vals[\"count\"] = \"abc\"", inherited("\"abc\"")),
        ("vals[0]['count'] = 'x'", in_list("'x'")),
        ("one['count'] = 'y'", in_list("'y'")),
    ];
    // `create` decorated with `@api.model_create_single`, which only exists up to 18.0
    let single: &[(&str, Option<(&str, &str)>)] = if list_by_model {
        &[]
    } else {
        &[
            ("vals[\"count\"] = \"single\"", inherited("\"single\"")),
            ("vals[0]['count'] = 'single item'", None),
            ("item['count'] = 'single loop'", None),
        ]
    };
    let all: Vec<_> = cases.iter().copied().chain(single.iter().copied()).collect();
    let failures = case_failures_in(&mut session, "value_types.py", &all);
    assert!(failures.is_empty(), "value type diagnostics:\n{}", failures.join("\n"));
}
