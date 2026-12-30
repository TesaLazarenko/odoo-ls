# SQL queries and their parameters, asserted by tests/diagnostics/sql_queries.rs: one case per statement, found by its line,
# which must stay unique and ASCII-only.
import sqlite3

from psycopg2.extras import execute_values

from odoo import models
from odoo.tools import SQL


class SqlQueries(models.Model):
    _name = "module_for_diagnostics.sql_queries"
    _description = "SQL queries"

    def counts(self, a, b, rows, values):
        cr = self.env.cr
        self.env.cr.execute("SELECT %s, %s", (a,))
        self.env.cr.execute("SELECT %s, %s", (a, b))
        self.env.cr.execute("SELECT %s, %s", [a, b, a])
        self._cr.execute("SELECT 1, %s", (a, b))
        cr.execute("SELECT 2, %s", (a, b))
        cr.execute("SELECT 2, %s", params=(a, b))
        cr.execute("SELECT 3, %s", (*rows, a))
        cr.execute("SELECT 4, %s", a)
        cr.execute("SELECT 5, %s")
        cr.execute("SELECT 6 WHERE x LIKE 'a%'")
        cr.execute("SELECT 7 WHERE x LIKE 'a%%' AND y = %s", (a,))
        cr.execute("SELECT 8 WHERE x LIKE 'a%' AND y = %s", (a,))
        cr.execute("SELECT 9, %(a)s", {"a": a, "b": b})
        cr.execute("SELECT 10, %(a)s", {"b": b})
        cr.execute("SELECT 11, %(a)s", (a,))
        cr.execute("SELECT 12, %s", {"a": a})
        cr.execute("SELECT 13, %(a)s", values)
        cr.execute("SELECT 14, %s", ())
        cr.executemany("INSERT 1 %s, %s", [(a, b), (a, b)])
        cr.executemany("INSERT 2 %s, %s", [(a, b), (a,)])
        cr.executemany("INSERT 3 %s, %s", rows)
        cr.execute_values("INSERT 4 VALUES %s", [(a, b), (a, b)])
        cr.execute_values("INSERT 5 VALUES %s, %s", [(a, b), (a, b)])
        execute_values(cr, "INSERT 6 VALUES %s", [(a, b), (a, b)])
        execute_values(cr, "INSERT 7 VALUES (%s, %s)", [(a, b), (a, b)])
        sqlite3.connect("x").cursor().execute("SELECT ?", (a,))
        self.execute("SELECT 15, %s", (a, b))

    def sql_class(self, a, b, rows, values, field):
        SQL("a1 = %s", a)
        SQL("a2 = %s", a, b)
        SQL("a3 = %(a)s", a=a, b=b)
        SQL("a4 = %(a)s", b=b)
        SQL("a5 = %(a)s AND %s", b, a=a)
        SQL("a6 = %s", a, to_flush=field)
        SQL("a7 = %s", *rows)
        SQL("a8 = %(a)s", **values)
        SQL("a9 = %s")

    def raises(self, a, b):
        with self.assertRaises(TypeError):
            SQL("b1 = %s", a, b)
