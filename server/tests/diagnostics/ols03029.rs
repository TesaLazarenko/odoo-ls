use std::path::PathBuf;

use odoo_ls_server::utils::PathSanitizer;

use super::common::{create_init_session, diag_on_line, get_diagnostics_for_path, setup_server};
use super::case_failures;

/// Test OLS03014 and OLS03029 on `_order`.
/// Each case is a class of `model_order.py`, found by its `_order` line.
/// An invalid `_order` gets exactly one Error, pointing at the given text.
#[test]
fn test_ols03029_model_order() {
    // (the `_order` statement as written, then the expected code and the text it points at, if invalid)
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("_order = 'name desc, id'", None),
        ("_order = 'name DESC NULLS LAST'", None),
        ("_order = 'parent_id.id desc'", None),
        ("_order = 'na' 'me'", None),
        (r#"_order = "name,\tid""#, None),
        ("_order = ''", None),
        ("_order = 'unknown_field'", Some(("OLS03014", "unknown_field"))),
        // Quotes and `:func` are not supported, so they are looked up as written
        (r#"_order = '"name"'"#, Some(("OLS03014", r#""name""#))),
        ("_order = 'name:month desc'", Some(("OLS03014", "name:month"))),
        ("_order = 'name dsc'", Some(("OLS03029", "dsc"))),
        ("_order = 'name nulls'", Some(("OLS03029", "nulls"))),
        ("_order = 'name nulls firts'", Some(("OLS03029", "firts"))),
        ("_order = 'name nulls first desc'", Some(("OLS03029", "desc"))),
        ("_order = 'name nulls  first'", Some(("OLS03029", "nulls  first"))),
        ("_order = 'name,,id'", Some(("OLS03029", ","))),
        ("_order = 'name,'", Some(("OLS03029", ","))),
        // Two empty items around one comma are reported once
        ("_order = ','", Some(("OLS03029", ","))),
        // Without a comma, the empty item is reported at the start of the string
        ("_order = ' '", Some(("OLS03029", " "))),
        // Properties of other field types than many2one are not checked
        ("_order = 'name.id'", None),
        ("_order = 'parent_id.name'", Some(("OLS03029", "name"))),
        ("_order = '.id desc'", Some(("OLS03029", ".id"))),
        // A property is required after the dot, whatever the field
        ("_order = 'parent_id.'", Some(("OLS03029", "."))),
        ("_order = 'parent_id. desc'", Some(("OLS03029", "."))),
        ("_order = 'name.'", Some(("OLS03029", "."))),
        // An annotated assignment is validated like the plain one
        ("_order: str = 'unknown_field'", Some(("OLS03014", "unknown_field"))),
        // A constant is not validated, so no diagnostic on `_order` nor on the constant's string
        ("_order = ORDER", None),
        ("ORDER = 'unknown_field'", None),
        // With `# noqa: OLS03014` on the class, only the wrong direction is reported
        ("_order = 'unknown_noqa_field dsc'", Some(("OLS03029", "dsc"))),
    ];
    let failures = case_failures("model_order.py", cases);
    assert!(
        failures.is_empty(),
        "_order diagnostics:\n{}",
        failures.join("\n")
    );
}

/// Test OLS03014 and OLS03029 on the `order` of a search method, by keyword or by position, on the model searched.
/// Each case is a call of `search_order.py`, found by its line.
/// Only a string literal given to a search method is validated.
/// A call to an override also evaluates to the base method, which declares `order`,
/// so each error is reported once, whether the override declares `order` or not.
#[test]
fn test_ols03029_search_order() {
    // (the call as written, then the expected code and the text it points at, if invalid)
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.search([], order='name desc, parent_id.id')", None),
        ("self.search([], order='name dsc')", Some(("OLS03029", "dsc"))),
        ("self.search([], order='unknown_search_field')", Some(("OLS03014", "unknown_search_field"))),
        // By position
        ("self.search([], 0, None, 'parent_id.name')", Some(("OLS03029", "name"))),
        // A field and at most one property of it, whatever the type of the field
        ("self.search([], order='name.lang.code desc')", Some(("OLS03029", ".code"))),
        ("self.search([], order='parent_id.parent_id.name')", Some(("OLS03029", ".name"))),
        // The other search methods
        ("self.search_fetch([], ['name'], order='name nulls')", Some(("OLS03029", "nulls"))),
        ("self.search_read([], order='name,,id')", Some(("OLS03029", ","))),
        // An empty order is the default order of the model
        ("self.search([], order='')", None),
        // Not a string literal
        ("self.search([], order=self._order)", None),
        // The fields of the model searched, not of the class the call is in
        ("self.env['search_order.kwargs'].search([], order='parent_id')", Some(("OLS03014", "parent_id"))),
        // Not a search method
        ("return self.with_context(order='unknown_context_field')", None),
        // Named like a search method, on a class that is not a model
        ("self.search('x', order='unknown_plain_field desc')", None),
        // An override that takes the order in `**kwargs`, or in `*args` by position
        ("self._search([], order='name desc')", None),
        ("self._search([], order='name dsc')", Some(("OLS03029", "dsc"))),
        ("self._search([], order='unknown_kwargs_field')", Some(("OLS03014", "unknown_kwargs_field"))),
        ("self._search([], 0, None, 'unknown_args_field')", Some(("OLS03014", "unknown_args_field"))),
        // An override that declares `order` too
        ("self.search_read([], order='unknown_declared_field')", Some(("OLS03014", "unknown_declared_field"))),
        ("self.search_read([], None, 0, None, 'name dsc')", Some(("OLS03029", "dsc"))),
    ];
    let failures = case_failures("search_order.py", cases);
    assert!(
        failures.is_empty(),
        "search order diagnostics:\n{}",
        failures.join("\n")
    );
}

/// Test OLS03014 and OLS03029 on the key of `sorted` given as a string. Before 19.0 it is the name of one field
/// (`itemgetter(key)`), so anything else is reported from its first char that is not in a field name. From 19.0 it is
/// an order (`_sorted_order_to_function`): each item matches `regex_order`, may add a `:func`, and names a field and
/// at most one property of it; a relational field must be a many2one, with no property or `.id`.
/// An unknown field is OLS03014 in all versions, unless the model is unknown or the field may exist at run time.
#[test]
fn test_ols03029_sorted_key() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let before_19 = session.sync_odoo.version < (19, 0);
    // the expected diagnostic before 19.0, then from 19.0
    let by_version = |before: Option<(&'static str, &'static str)>, from: Option<(&'static str, &'static str)>| {
        if before_19 { before } else { from }
    };
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.sorted('name')", None),
        ("self.sorted('parent_id.name')", by_version(Some(("OLS03029", ".name")), Some(("OLS03029", "name")))),
        (
            "self.sorted(key='parent_id.parent_id.name desc')",
            by_version(Some(("OLS03029", ".parent_id.name desc")), Some(("OLS03029", ".name"))),
        ),
        ("self.sorted(key=lambda record: record.name)", None),
        // An empty key is a KeyError before 19.0, and does not match `regex_order` from 19.0
        ("self.sorted('')", Some(("OLS03029", "''"))),
        // Directions, items and spaces are only read from 19.0
        ("self.sorted('name desc')", by_version(Some(("OLS03029", " desc")), None)),
        ("self.sorted('name, id')", by_version(Some(("OLS03029", ", id")), None)),
        ("self.sorted(' name')", by_version(Some(("OLS03029", " name")), None)),
        ("self.sorted('name:month')", by_version(Some(("OLS03029", ":month")), None)),
        (r#"self.sorted('"name"')"#, Some(("OLS03029", r#""name""#))),
        // The field is looked up as written, case included
        ("self.sorted('unknown_sorted_field')", Some(("OLS03014", "unknown_sorted_field"))),
        ("self.sorted('Name')", Some(("OLS03014", "Name"))),
        // Keywords and items from 19.0
        ("self.sorted('name dsc')", by_version(Some(("OLS03029", " dsc")), Some(("OLS03029", "dsc")))),
        (
            "self.sorted('name nulls  first')",
            by_version(Some(("OLS03029", " nulls  first")), Some(("OLS03029", "nulls  first"))),
        ),
        ("self.sorted('name,')", Some(("OLS03029", ","))),
        // A relational field: itemgetter gives a recordset before 19.0, only a many2one sorts from 19.0
        ("self.sorted('child_ids')", by_version(None, Some(("OLS03029", "child_ids")))),
        ("self.sorted('parent_id')", None),
        ("self.sorted('parent_id.id desc')", by_version(Some(("OLS03029", ".id desc")), None)),
        ("self.sorted('id')", None),
        // A manual field may exist at run time
        ("self.sorted('x_manual_sorted')", None),
        // The fields of the model sorted, not of the class the call is in
        ("self.env['search_order.kwargs'].sorted('parent_id')", Some(("OLS03014", "parent_id"))),
        // A field and its property from 19.0: each part must be there and be a name
        ("self.sorted('parent_id.')", by_version(Some(("OLS03029", ".")), Some(("OLS03029", ".")))),
        ("self.sorted('.id')", by_version(Some(("OLS03029", ".id")), Some(("OLS03029", ".id")))),
        // `:func` from 19.0: letters and `_`, not read otherwise
        ("self.sorted('name:')", by_version(Some(("OLS03029", ":")), Some(("OLS03029", ":")))),
        ("self.sorted('name:m1')", by_version(Some(("OLS03029", ":m1")), Some(("OLS03029", ":m1")))),
        ("self.sorted('parent_id:month')", by_version(Some(("OLS03029", ":month")), None)),
        // Relational fields from 19.0: a property only on a many2one, and only `id`, compared case included
        ("self.sorted('child_ids.id')", by_version(Some(("OLS03029", ".id")), Some(("OLS03029", "child_ids")))),
        ("self.sorted('parent_id.ID')", by_version(Some(("OLS03029", ".ID")), Some(("OLS03029", "ID")))),
        // A field that is not relational from 19.0: a property only on a date or a datetime, and of their own
        ("self.sorted('name.id')", by_version(Some(("OLS03029", ".id")), Some(("OLS03029", "id")))),
        ("self.sorted('sort_day.month_number')", by_version(Some(("OLS03029", ".month_number")), None)),
        ("self.sorted('sort_day.hour_number')", by_version(Some(("OLS03029", ".hour_number")), Some(("OLS03029", "hour_number")))),
        ("self.sorted('sort_moment.hour_number desc')", by_version(Some(("OLS03029", ".hour_number desc")), None)),
        ("self.sorted('sort_moment.month')", by_version(Some(("OLS03029", ".month")), Some(("OLS03029", "month")))),
        ("self.sorted('display_name.no_error')", by_version(Some(("OLS03029", ".no_error")), None)),
        // Each item of the key from 19.0
        (
            "self.sorted('name, unknown_sorted_field2')",
            by_version(Some(("OLS03029", ", unknown_sorted_field2")), Some(("OLS03014", "unknown_sorted_field2"))),
        ),
        ("self.sorted('name, child_ids')", by_version(Some(("OLS03029", ", child_ids")), Some(("OLS03029", "child_ids")))),
        // An unknown model: the field is not looked up
        ("return self.env[model_name].sorted('anything desc')", None),
        // Records of any model: only the syntax is checked
        ("return records.sorted('any_field desc')", by_version(Some(("OLS03029", " desc")), None)),
        // An abstract model: the records are of a concrete model, which has the field
        ("return self.sorted('concrete_sorted_field')", None),
        ("return self.sorted('unknown_mixin_sorted_field')", Some(("OLS03014", "unknown_mixin_sorted_field"))),
    ];
    let failures = super::case_failures_in(&mut session, "search_order.py", cases);
    assert!(failures.is_empty(), "sorted key diagnostics:\n{}", failures.join("\n"));
}

/// An order that is one multibyte space is reported over the whole character: a range ending inside it would panic.
#[test]
fn test_ols03029_multibyte_space() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data/addons/module_for_diagnostics/models/model_order.py")
        .sanitize();
    let diagnostics = get_diagnostics_for_path(&mut session, &path);
    let text = std::fs::read_to_string(&path).unwrap();
    for space in ['\u{a0}', '\u{3000}'] {
        let statement = format!("_order = '{space}'");
        let line = text.lines().position(|line| line.trim() == statement).unwrap();
        let start = text.lines().nth(line).unwrap().find(space).unwrap() as u32;
        let ranges: Vec<_> = diag_on_line(&diagnostics, line as u32)
            .iter()
            .map(|diagnostic| (diagnostic.range.start.character, diagnostic.range.end.character))
            .collect();
        // both characters are one UTF-16 code unit
        assert_eq!(ranges, [(start, start + 1)], "{statement}");
    }
}
