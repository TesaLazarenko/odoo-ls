use odoo_ls_server::core::odoo::SyncOdoo;

use super::case_failures_in;
use crate::common::{create_init_session, setup_server};

fn major_version(odoo: &SyncOdoo) -> u32 {
    odoo.version.major
}

/// OLS03047: the parameters of a query against the placeholders of its text.
#[test]
fn test_sql_parameters() {
    let (mut odoo, config) = setup_server(true);
    let mut session = create_init_session(&mut odoo, config);
    let version = major_version(session.sync_odoo);
    let wrong = |pointed: &'static str| Some(("OLS03047", pointed));
    let cases: &[(&str, Option<(&str, &str)>)] = &[
        ("self.env.cr.execute(\"SELECT %s, %s\", (a,))", wrong("(a,)")),
        ("self.env.cr.execute(\"SELECT %s, %s\", (a, b))", None),
        ("self.env.cr.execute(\"SELECT %s, %s\", [a, b, a])", wrong("[a, b, a]")),
        ("self._cr.execute(\"SELECT 1, %s\", (a, b))", wrong("(a, b)")),
        ("cr.execute(\"SELECT 2, %s\", (a, b))", wrong("(a, b)")),
        ("cr.execute(\"SELECT 2, %s\", params=(a, b))", wrong("(a, b)")),
        ("cr.execute(\"SELECT 3, %s\", (*rows, a))", None),
        ("cr.execute(\"SELECT 4, %s\", a)", None),
        ("cr.execute(\"SELECT 5, %s\")", None),
        ("cr.execute(\"SELECT 6 WHERE x LIKE 'a%'\")", None),
        ("cr.execute(\"SELECT 7 WHERE x LIKE 'a%%' AND y = %s\", (a,))", None),
        ("cr.execute(\"SELECT 8 WHERE x LIKE 'a%' AND y = %s\", (a,))", wrong("\"SELECT 8 WHERE x LIKE 'a%' AND y = %s\"")),
        ("cr.execute(\"SELECT 9, %(a)s\", {\"a\": a, \"b\": b})", None),
        ("cr.execute(\"SELECT 10, %(a)s\", {\"b\": b})", wrong("{\"b\": b}")),
        ("cr.execute(\"SELECT 11, %(a)s\", (a,))", wrong("(a,)")),
        ("cr.execute(\"SELECT 12, %s\", {\"a\": a})", wrong("{\"a\": a}")),
        ("cr.execute(\"SELECT 13, %(a)s\", values)", None),
        // before Odoo 19 empty parameters are none
        ("cr.execute(\"SELECT 14, %s\", ())", if version < 19 { None } else { wrong("()") }),
        ("cr.executemany(\"INSERT 1 %s, %s\", [(a, b), (a, b)])", None),
        ("cr.executemany(\"INSERT 2 %s, %s\", [(a, b), (a,)])", wrong("(a,)")),
        ("cr.executemany(\"INSERT 3 %s, %s\", rows)", None),
        ("cr.execute_values(\"INSERT 4 VALUES %s\", [(a, b), (a, b)])", None),
        ("cr.execute_values(\"INSERT 5 VALUES %s, %s\", [(a, b), (a, b)])", wrong("\"INSERT 5 VALUES %s, %s\"")),
        ("execute_values(cr, \"INSERT 6 VALUES %s\", [(a, b), (a, b)])", None),
        ("execute_values(cr, \"INSERT 7 VALUES (%s, %s)\", [(a, b), (a, b)])", wrong("\"INSERT 7 VALUES (%s, %s)\"")),
        ("sqlite3.connect(\"x\").cursor().execute(\"SELECT ?\", (a,))", None),
        ("SQL(\"a1 = %s\", a)", None),
        ("SQL(\"a2 = %s\", a, b)", wrong("a, b")),
        ("SQL(\"a3 = %(a)s\", a=a, b=b)", None),
        ("SQL(\"a4 = %(a)s\", b=b)", wrong("b=b")),
        ("SQL(\"a5 = %(a)s AND %s\", b, a=a)", wrong("a=a")),
        ("SQL(\"a6 = %s\", a, to_flush=field)", if version < 18 { wrong("to_flush=field") } else { None }),
        ("SQL(\"a7 = %s\", *rows)", None),
        ("SQL(\"a8 = %(a)s\", **values)", None),
        ("SQL(\"a9 = %s\")", None),
        ("SQL(\"b1 = %s\", a, b)", None),
    ];
    let failures = case_failures_in(&mut session, "sql_queries.py", cases);
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
