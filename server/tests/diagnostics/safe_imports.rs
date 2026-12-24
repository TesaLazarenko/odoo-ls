use super::case_failures;

/// An import of a module outside the dependencies is safe behind an `except` that catches its `ImportError`:
/// `ModuleNotFoundError`, a tuple with it, `Exception`, a bare `except`. Not behind another exception.
#[test]
fn test_safe_imports() {
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("import odoo.addons.module_1 as module_one", None),
        ("from odoo.addons.module_1 import models as module_one_models", None),
        ("import odoo.addons.module_2 as module_two", None),
        ("import odoo.addons.module_2.models as module_two_models", None),
        ("import odoo.addons.module_1.models as unsafe_models  # noqa: F401", Some(("OLS03003", "odoo.addons.module_1.models as unsafe_models"))),
    ];
    let failures = case_failures("safe_imports.py", cases);
    assert!(failures.is_empty(), "safe imports:\n{}", failures.join("\n"));
}
