use super::case_failures;

/// The methods that the server adds to the field classes of Odoo that inherit theirs (`__init__`, `__get__`) have no
/// parameters, so they tell nothing about the arguments of a call.
#[test]
fn test_field_classes() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("super().__init__(string=string, packing=packing, **kwargs)", None),
        ("return super().__get__(record, owner)", None),
        ("super().__init__(string, **kwargs)", None),
        ("fields.Integer.__init__(self, *args, **kwargs)", None),
        // written without parameters
        ("return self.shown()", Some(("OLS01007", "self.shown()"))),
    ];
    let failures = case_failures("field_classes.py", cases);
    assert!(failures.is_empty(), "field classes:\n{}", failures.join("\n"));
}
