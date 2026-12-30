use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

/// The names of fields, the values and the domains given to the methods of the ORM.
#[test]
fn test_orm_call_args() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.mapped(\"name\")", None),
        ("self.mapped(\"partner_id.email\")", None),
        ("self.mapped(given)", None),
        ("self.mapped(\"nmae\")", Some(("OLS03014", "nmae"))),
        ("self.mapped(\"partner_id.emial\")", Some(("OLS03014", "emial"))),
        ("self.filtered(\"prise\")", Some(("OLS03014", "prise"))),
        ("self.read([\"name\", \"stat\"])", Some(("OLS03014", "stat"))),
        ("self.search_read([], [\"conut\"])", Some(("OLS03014", "conut"))),
        ("self.read([\"name\", \"price\"])", None),
        ("self._read_group([], [\"partner_id\"], [\"price:sum\"])", None),
        ("self._read_group([], [\"partnr_id\"], [\"price:sum\"])", Some(("OLS03014", "partnr_id"))),
        ("self._read_group([], [\"partner_id\"], [\"price:summ\"])", Some(("OLS03036", "summ"))),
        ("self.create(good)", None),
        ("bad = {\"nmae\": \"a\"}", Some(("OLS03014", "\"nmae\""))),
        ("self.create(bad)", None),
        ("self.write({\"child_ids\": [(0, 0, {\"name\": \"a\"})]})", None),
        ("self.write({\"child_ids\": [(0, 0, {\"naem\": \"a\"})]})", Some(("OLS03014", "\"naem\""))),
        ("self.write({\"child_ids\": [(9, 0, 0)]})", Some(("OLS03038", "(9, 0, 0)"))),
        ("self.search([(\"price\", \"=\", 5)])", None),
        ("self.search([(\"price\", \"=\", given)])", None),
        ("self.search([(\"price\", \"=\", \"abc\")])", Some(("OLS03037", "\"abc\""))),
        ("self.search([(\"day\", \"=\", \"2024-02-30\")])", Some(("OLS03037", "\"2024-02-30\""))),
        ("self.search([(\"day\", \"=\", \"2024-02-28\")])", None),
        ("domain = [(\"prcie\", \"=\", 5)]", Some(("OLS03011", "\"prcie\""))),
        ("self.search(domain)", None),
        ("self.search(other + [(\"cuont\", \"=\", 5)])", Some(("OLS03011", "\"cuont\""))),
        ("self.search(other + [(\"count\", \"=\", 5)])", None),
        ("self.filtered(lambda record: record.partner_id)", None),
        ("self.filtered(lambda record: record.partnre_id)", Some(("OLS03034", "partnre_id"))),
        ("self.child_ids.sorted(key=lambda record: record.partner_id.emali)", Some(("OLS03034", "emali"))),
        ("child.name = \"a\"", None),
        ("child.naame = \"a\"", Some(("OLS03034", "naame"))),
        ("self.env.user.has_group(\"base.group_user\")", None),
        ("self.env.user.has_group(\"base.group_usr\")", Some(("OLS05054", "\"base.group_usr\""))),
        ("kept = {\"name\": \"a\", \"not_a_field_1\": 1}", None),
        ("popped = {\"name\": \"a\", \"not_a_field_2\": 1}", None),
        ("cleaned = {\"name\": \"a\", \"not_a_field_3\": taken}", None),
        ("more = {\"name\": \"a\", \"not_a_field_4\": 1}", Some(("OLS03014", "\"not_a_field_4\""))),
        ("partner.mapped(\"not_a_field_5\")", None),
        ("partner_upper_id = fields.Many2one(\"res.partner\", ondelete=\"CASCADE\")", None),
        ("return super().only_here()", Some(("OLS03034", "only_here"))),
        ("amount = fields.Monetary(currency_field=\"currency_id\")", None),
        ("amount_typo = fields.Monetary(currency_field=\"curency_id\")", Some(("OLS03014", "curency_id"))),
        ("partner_id = fields.Many2one(\"res.partner\", ondelete=\"cascade\")", None),
        ("partner_typo_id = fields.Many2one(\"res.partner\", ondelete=\"cascad\")", Some(("OLS03039", "\"cascad\""))),
        ("good_ids = fields.Many2many(\"res.partner\", \"good_rel\", domain=\"[('name', '=', partner_id)]\")", None),
        ("wrong_id = fields.Many2one(\"res.partner\", domain=\"[('naem', '=', partner_id)]\")", Some(("OLS03014", "naem"))),
        ("list_id = fields.Many2one(\"res.partner\", domain=[(\"nmea\", \"=\", \"a\")])", Some(("OLS03011", "\"nmea\""))),
        // a list of names may be read at run time, a path of `mapped` is only data
        ("self.listed_member", None),
        ("self.typo_member", Some(("OLS03034", "typo_member"))),
    ];
    let failures = case_failures_in(&mut session, "orm_call_args.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
