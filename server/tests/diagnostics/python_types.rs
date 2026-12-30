use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

/// An attribute, an operator, an item, an argument or a returned value that the types do not allow.
#[test]
fn test_python_types() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.size = 1", None),
        ("return \"shelf\"", None),
        ("return \"wrong\"", Some(("OLS01017", "\"wrong\""))),
        ("return 5", None),
        ("\"abc\".upper()", None),
        ("\"abc\".uper()", Some(("OLS01013", "uper"))),
        ("self.name.strip()", None),
        ("self.name.stripp()", Some(("OLS01013", "stripp"))),
        ("self.count.strip()", Some(("OLS01013", "strip"))),
        ("Shelf().label()", None),
        ("Shelf().lable()", Some(("OLS01013", "lable"))),
        ("given.anything()", None),
        ("base().extra", None),
        ("type(self).anything", None),
        ("self.data.anything", None),
        ("json.dumps({})", None),
        ("json.dmups({})", Some(("OLS01013", "dmups"))),
        ("\"a\" + \"b\"", None),
        ("\"a\" + 5", Some(("OLS01014", "\"a\" + 5"))),
        ("5 + given", None),
        ("self.name + self.count", Some(("OLS01014", "self.name + self.count"))),
        ("self.count + 1.5", None),
        ("-self.name", Some(("OLS01015", "-self.name"))),
        ("5 in self.count", Some(("OLS01015", "self.count"))),
        ("self.day < 5", Some(("OLS01014", "self.day < 5"))),
        ("row[1]", None),
        ("row[2]", Some(("OLS01016", "row[2]"))),
        ("self.count[0]", Some(("OLS01015", "self.count[0]"))),
        ("self.name[0]", None),
        ("self.count()", Some(("OLS01015", "self.count()"))),
        ("takes_int(5)", None),
        ("takes_int(\"x\")", Some(("OLS01017", "\"x\""))),
        ("takes_int(given)", None),
        ("takes_int(None)", None),
        ("takes_float(5)", None),
        ("takes_float(\"y\")", Some(("OLS01017", "\"y\""))),
        ("value.upper()", None),
        ("value + 5", None),
        ("for item in self.count:", Some(("OLS01015", "self.count"))),
    ];
    let failures = case_failures_in(&mut session, "python_types.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
