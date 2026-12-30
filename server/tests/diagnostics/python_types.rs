use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};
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
        ("Row(\"a\", 1)", None),
        ("Row(1)", Some(("OLS01017", "1"))),
        ("Row(\"a\", size=\"b\")", Some(("OLS01017", "\"b\""))),
        ("Row(\"a\", maker())", None),
        ("Spec(5.0, \"a\")", None),
        ("Row(\"a\").size = 5", None),
        ("Row(\"a\").size = \"five\"", Some(("OLS01017", "\"five\""))),
        ("Row(\"a\").is_big = True", Some(("OLS01020", "is_big"))),
        ("Row(\"a\").kept = 2", None),
        ("one, two = pair()", None),
        ("one, two, three = pair()", Some(("OLS01017", "pair()"))),
        ("range(row_id)", None),
        ("range(5)", None),
        ("range(\"5\")", Some(("OLS01017", "\"5\""))),
        ("int(\"5\")", None),
        ("perhaps(row_id).label()", None),
        ("def attributes(self, given, more):", Some(("OLS02012", "more"))),
        ("def operators(self, given, more=None):", None),
        ("self.browse(\"5\")", Some(("OLS01017", "\"5\""))),
        ("self.browse(5)", None),
        ("item.title", None),
        ("ctypes.c_int16.from_address(1)", None),
        ("logging.RUNBOT", None),
        ("logging.warnig(\"a\")", Some(("OLS01013", "warnig"))),
        ("Shelf().labl()  # type: ignore", None),
        ("names = [node.id for node in ast.walk(tree) if isinstance(node, ast.Name)]", None),
        ("others = [node.idd for node in ast.walk(tree)]", Some(("OLS01013", "idd"))),
        ("def read(self, amount: int, label: str) -> int:", None),
        ("def read(self, amount: str, label: str) -> int:", Some(("OLS01017", "str"))),
        ("return [\"x\"]", Some(("OLS01017", "\"x\""))),
        ("return [1, 2]", None),
        ("self.__dict__.update({\"value\": 1})", None),
        ("self.__dict__.pop(\"other\", None)", None),
        ("return NotImplemented", None),
        ("line[\"label\"]", None),
        ("line[\"labbel\"]", Some(("OLS01016", "\"labbel\""))),
        ("mode(\"a\")", None),
        ("mode(\"c\")", Some(("OLS01017", "\"c\""))),
        ("mode(row_id)", None),
        ("re.sub(\"a\", 5, \"x\")", Some(("OLS01017", "5"))),
        ("re.sub(\"a\", \"b\", \"x\")", None),
        ("re.sub(\"a\", lambda match: \"b\", \"x\")", None),
        ("\", \".join([\"a\", \"b\"])", None),
        ("\", \".join([\"a\", 5])", Some(("OLS01017", "5"))),
        ("\", \".join([row_id])", None),
        ("int([1])", Some(("OLS01017", "[1]"))),
        ("int(5.5)", None),
        ("def keywords(self, *, label: str, amount: int): ...", None),
        ("def rest(self, amount: int, *others: int, label: str): ...", None),
        ("def ignored(self, amount: str): ...  # type: ignore[override]", None),
        ("return line[\"unknown_key\"]", None),
        ("return [\"ignored\"]  # type: ignore", None),
        ("with_missing(\"text\")", None),
        ("with_json([11])", None),
        ("os.stat(\"file\").st_birthtime", None),
        ("\" \".join([3])  # type: ignore", None),
        ("range(size)", None),
        ("either + \"in the handler\"", None),
        ("render = lambda: either + \"in a closure\"", None),
    ];
    let failures = case_failures_in(&mut session, "python_types.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// OLS01021 is disabled by default: a value that a function declares to be None too.
#[test]
fn test_optional_values() {
    let (mut odoo, mut config) = setup_server(true);
    config.set_diagnostic_setting(DiagnosticCode::OLS01021, DiagnosticSetting::Warning);
    config.set_diagnostic_setting(DiagnosticCode::OLS01022, DiagnosticSetting::Warning);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[(&str, Option<(&str, &str)>)] = &[("perhaps(row_id).label()", Some(("OLS01021", "label"))), ("Shelf().label()", None),
        ("self.note.upper()", Some(("OLS01021", "upper"))), ("self.title.upper()", None),
        ("self.note.lower() if self.note else \"\"", None), ("self.label.upper()", None),
        ("record.label.lower()", None),
        ("text.label()  # after the check", Some(("OLS01021", "label"))),
        ("def with_default(size: int = None, label: str | None = None): ...", Some(("OLS01022", "size: int = None")))];
    let failures = case_failures_in(&mut session, "python_types.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
