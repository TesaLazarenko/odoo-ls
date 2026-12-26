use super::{case_failures, case_failures_in};
use crate::common::{create_init_session, setup_server};

type Case = (&'static str, Option<(&'static str, &'static str)>);

fn check(cases: &[Case]) {
    let failures = case_failures("setattr_fields.py", cases);
    assert!(failures.is_empty(), "fields added with setattr:\n{}", failures.join("\n"));
}

/// `setattr(Demo, name, field)` and `field.__set_name__(Demo, name)` for the names of a loop: any field may exist on the
/// model, no check says that one does not. The other models keep their reports.
#[test]
fn test_setattr_fields_may_exist() {
    check(&[
        ("_rec_name = 'title'", None),
        ("_order = 'code desc'", None),
        ("line_ids = fields.One2many('setattr_fields.demo', 'owner_id')", None),
        ("same_title = fields.Char(related='title')", None),
        ("parent_title = fields.Char(related='parent_id.title')", None),
        ("@api.depends('title', 'parent_id.title')", None),
        ("@api.constrains('title')", None),
        ("@api.onchange('code')", None),
        ("self.create({'name': 'a', 'title': 'b'})", None),
        ("self.write({'title': 'b'})", None),
        ("self.copy({'title': 'b'})", None),
        ("self.new({'title': 'b'})", None),
        ("self.search([('title', '=', 'b')], order='title')", None),
        ("self.search([('parent_id.title', '=', 'b')])", None),
        ("self.filtered_domain([('title', '=', 'b')])", None),
        ("self.search([('code.name', '=', 'b')], order='code.id')", None),
        ("self.sorted('title')", None),
        ("self.mapped('title')", None),
        ("return self.title", None),
        // the path goes through the model, from another one
        ("demo_title = fields.Char(related='demo_id.title')", None),
        ("self.search([('demo_id.title', '=', 'o')])", None),
        // another model, at the end of a path or not
        ("other_title = fields.Char(related='other_id.title')", Some(("OLS03014", "related='other_id.title'"))),
        ("@api.depends('parent_id.other_id.title')", Some(("OLS03014", "'parent_id.other_id.title'"))),
        ("self.search([('other_id.title', '=', 'b')])", Some(("OLS03011", "'other_id.title'"))),
        ("self.env['setattr_fields.other'].create({'title': 'b'})", Some(("OLS03014", "'title'"))),
        ("_rec_name = \"title\"", Some(("OLS03014", "title"))),
        ("typo_title = fields.Char(related='demoo_id.title')", Some(("OLS03014", "related='demoo_id.title'"))),
        ("self.search([('title', '=', 'o')])", Some(("OLS03011", "'title'"))),
    ]);
}

/// The models that have the fields of the class have those added to it: by `_inherit`, by `_inherits`, as another class of
/// the same model. Not the model it inherits.
#[test]
fn test_setattr_fields_are_inherited() {
    check(&[
        ("_rec_name = 'heir_title'", None),
        ("_rec_name = 'delegate_title'", None),
        ("_order = 'extension_title'", None),
        ("_order = 'title_of_child'", None),
        ("_rec_name = 'title_of_child'", Some(("OLS03014", "title_of_child"))),
        ("_rec_name = 'title_of_extension'", None),
        ("_order = 'title_of_extension'", None),
    ]);
}

/// A literal name adds only the field of that name, whatever the order of the two calls.
#[test]
fn test_setattr_literal_names() {
    check(&[
        ("_rec_name = 'literal_title'", None),
        ("_order = 'literal_titel'", Some(("OLS03014", "literal_titel"))),
        ("_rec_name = 'title_reversed'", None),
        ("_rec_name = 'title_same_field'", None),
        ("_order = 'title_same_field_too'", None),
    ]);
}

/// `setattr` alone adds no field: Odoo collects those that `__set_name__` notes on the class. `__set_name__` alone notes
/// one, but leaves the class without the attribute: such a field can not be read, nor related, nor inherited.
#[test]
fn test_one_of_the_calls_adds_nothing() {
    check(&[
        ("_rec_name = 'title_alone'", Some(("OLS03014", "title_alone"))),
        ("_order = 'title_alone_in_loop'", Some(("OLS03014", "title_alone_in_loop"))),
        ("_rec_name = 'title_alone_in_function'", Some(("OLS03014", "title_alone_in_function"))),
        ("_rec_name = 'title_name_alone'", Some(("OLS03014", "title_name_alone"))),
    ]);
}

/// The two calls are a pair when they are for the same class, field and name, in the same body.
#[test]
fn test_calls_that_are_no_pair() {
    check(&[
        ("_rec_name = 'title_two_names'", Some(("OLS03014", "title_two_names"))),
        ("_order = 'title_other_name'", Some(("OLS03014", "title_other_name"))),
        ("_rec_name = 'title_two_classes'", Some(("OLS03014", "title_two_classes"))),
        ("_rec_name = 'title_two_classes_too'", Some(("OLS03014", "title_two_classes_too"))),
        ("_rec_name = 'title_two_fields'", Some(("OLS03014", "title_two_fields"))),
        ("_rec_name = 'title_two_bodies'", Some(("OLS03014", "title_two_bodies"))),
    ]);
}

/// Only a field adds one, and only to a class known for certain that is a model, and not that of the registry.
#[test]
fn test_setattr_values_and_classes() {
    check(&[
        ("_rec_name = 'title_of_values'", Some(("OLS03014", "title_of_values"))),
        ("_rec_name = 'title_of_shadowed'", Some(("OLS03014", "title_of_shadowed"))),
        ("_rec_name = 'title_of_unknown'", Some(("OLS03014", "title_of_unknown"))),
        ("_rec_name = 'title_of_type'", Some(("OLS03014", "title_of_type"))),
        ("_rec_name = 'title_in_loop'", None),
        ("_rec_name = 'title_in_second_loop'", Some(("OLS03014", "title_in_second_loop"))),
    ]);
}

/// A function that the body of a file calls, with the class or not.
#[test]
fn test_setattr_in_functions() {
    check(&[
        ("_rec_name = 'title_in_function'", None),
        ("_rec_name = 'title_given'", None),
        ("_order = 'titel_given'", Some(("OLS03014", "titel_given"))),
        ("_rec_name = 'title_given_field'", None),
        ("_rec_name = 'title_given_keywords'", None),
        ("_rec_name = 'title_given_names'", None),
        ("_rec_name = 'title_not_given'", Some(("OLS03014", "title_not_given"))),
        ("_order = 'title_given_plain'", Some(("OLS03014", "title_given_plain"))),
        // the name is not the one given
        ("_rec_name = 'other_title'", None),
        ("_rec_name = 'title_imported'", None),
        ("_rec_name = 'title_imported_dotted'", None),
        ("_rec_name = 'title_imported_nothing'", Some(("OLS03014", "title_imported_nothing"))),
    ]);
}

/// The two calls of Odoo itself: the field `global` of `ir.rule`, known without them too, hides no other name. `add_field` of the ORM, whose
/// parameters are `type[BaseModel]` and `Field`, adds nothing to every model: the other tests have their reports.
#[test]
fn test_setattr_of_odoo() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    if session.model_mgr().get_model("ir.rule").is_none_or(|model| !model.has_symbols(session.st())) {
        return; // Odoo 20 has no such model
    }
    let cases: &[Case] = &[
        ("self.env['ir.rule'].search([('global', '=', True)])", None),
        ("self.env['ir.rule'].search([('globl', '=', True)])", Some(("OLS03011", "'globl'"))),
    ];
    let failures = case_failures_in(&mut session, "setattr_fields.py", cases);
    assert!(failures.is_empty(), "fields of ir.rule:\n{}", failures.join("\n"));
}

/// `locals()[name] = field` (or `vars()`) in the body of a class adds the field, any one when the name is not known. Not a value that is no
/// field, nor the call in a method.
#[test]
fn test_fields_of_a_class_body() {
    check(&[
        ("_rec_name = 'title_in_body'", None),
        ("_rec_name = 'title_literal_in_body'", None),
        ("_order = 'titel_literal_in_body'", Some(("OLS03014", "titel_literal_in_body"))),
        ("_rec_name = 'title_of_local_value'", Some(("OLS03014", "title_of_local_value"))),
    ]);
}

/// OLS03034 in a file that does not hold the name as a string.
#[test]
fn test_setattr_fields_are_members() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[Case] = &[
        ("of_added = self.env[\"setattr_fields.demo\"].titel", None),
        ("of_literal = self.env[\"setattr_fields.literal\"].literal_title", None),
        ("of_typo = self.env[\"setattr_fields.literal\"].literal_titel", Some(("OLS03034", "literal_titel"))),
        ("of_local = self.env[\"setattr_fields.locals\"].titel_in_body", None),
        ("of_local_typo = self.env[\"setattr_fields.locals_literal\"].titel_in_body", Some(("OLS03034", "titel_in_body"))),
    ];
    let failures = case_failures_in(&mut session, "missing_members.py", cases);
    assert!(failures.is_empty(), "members added with setattr:\n{}", failures.join("\n"));
}
