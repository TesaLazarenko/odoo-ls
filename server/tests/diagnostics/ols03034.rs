use odoo_ls_server::core::diagnostics::{DiagnosticCode, DiagnosticSetting};

use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

/// Test OLS03034: an attribute read on records that is no member of their model. Each case is a statement of `missing_members.py`, found by its line.
#[test]
fn test_ols03034_missing_members() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let missing = |pointed: &'static str| Some(("OLS03034", pointed));
    let tells_groups = session.sync_odoo.version >= (19, 0);
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        // an abstract model runs on the records of the models that inherit it
        ("on_mixin = self.total_of_the_concrete_model", None),
        ("own_field = self.name", None),
        ("own_method = self.mixin_method()", None),
        ("of_base = self.display_name", None),
        ("of_comodel = self.partner_id.email", None),
        ("of_env = self.env[\"res.partner\"].search([])", None),
        ("typo_field = self.nmae", missing("nmae")),
        ("typo_method = self.mixin_metod()", missing("mixin_metod")),
        ("typo_on_comodel = self.partner_id.emial", missing("emial")),
        ("typo_on_env = self.env[\"res.partner\"].serach([])", missing("serach")),
        ("typo_in_loop = line.partner_idd", missing("partner_idd")),
        ("typo_on_super = super().unknown_of_super(other)", missing("unknown_of_super")),
        // a field of the model on itself: its declared type is the comodel or `BaseModel`
        ("typo_on_parent = self.parent_id.emial_of_parent", missing("emial_of_parent")),
        ("typo_on_child = child.zipp", missing("zipp")),
        // a manual field, a name checked with `hasattr`, a base of unknown type, an assignment
        ("manual_field = self.x_studio_field", None),
        ("checked = self.added_at_run_time", None),
        ("of_unknown = other.anything", None),
        ("self.cached_value = 1", None),
        // the value may be of a type that is not known: an item of a dict with other values, another `return`
        ("of_mixed_dict = vals[\"other\"].items()", None),
        ("of_unknown_exit = self.either(func).any_other_member", None),
        ("of_known_exit = self.known().any_other_member", missing("any_other_member")),
        // Odoo refuses to set a name that is no member on a record, so it gives the name to no model; a class takes any
        ("record.assigned_on_any_model = 1", None),
        ("of_any_model = self.parent_id.assigned_on_any_model", missing("assigned_on_any_model")),
        // `grouped` tells its type since 19.0
        ("records.assigned_on_any_group = 1", if tells_groups { missing("assigned_on_any_group") } else { None }),
        ("of_any_group = self.country_id.assigned_on_any_group", missing("assigned_on_any_group")),
        ("of_patched_class = self.parent_id.patched_on_the_class", None),
    ];
    let failures = case_failures_in(&mut session, "missing_members.py", cases);
    assert!(failures.is_empty(), "missing member diagnostics:\n{}", failures.join("\n"));
}

/// OLS03034 can be disabled.
#[test]
fn test_ols03034_disabled() {
    let (mut odoo, mut config) = setup_server(true);
    config.set_diagnostic_setting(DiagnosticCode::OLS03034, DiagnosticSetting::Disabled);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[(&str, Option<(&str, &str)>)] = &[("typo_field = self.nmae", None), ("typo_on_comodel = self.partner_id.emial", None)];
    let failures = case_failures_in(&mut session, "missing_members.py", cases);
    assert!(failures.is_empty(), "missing member diagnostics when disabled:\n{}", failures.join("\n"));
}
