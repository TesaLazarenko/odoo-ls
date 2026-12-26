//! `typing.Self` written through its module, and the annotations that say nothing of the type: bare `Final` and `ClassVar`.
//! Fixture `annotations_without_type.py`: the hover of `s1_dotted` shows the type of what it is assigned.

use odoo_ls_server::threads::SessionInfo;

use crate::test_none_narrowing::{check, load_file, probe};

fn check_probes(session: &mut SessionInfo, form: &str, expectations: &[(&str, &str)]) {
    let fixture = load_file(session, "annotations_without_type.py");
    let cases = expectations.iter().map(|(name, expected)| (*name, probe(session, &fixture, name), *expected)).collect();
    check(form, cases);
}

pub fn test_dotted_self(mut session: SessionInfo) {
    check_probes(&mut session, "typing.Self", &[("s1_dotted", "Sub"), ("s1_quoted", "Sub"), ("s1_listed", "list[Sub]")]);
}

pub fn test_annotations_without_type(mut session: SessionInfo) {
    check_probes(&mut session, "Final and ClassVar", &[
        ("s2_name", "str"), ("s2_dotted", "int"), ("s2_typed", "str"), ("s2_class", "int"), ("s2_attribute", "str"),
    ]);
}
