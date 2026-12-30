# Values put into the text of SQL queries, asserted by tests/diagnostics/sql_text.rs: one case per statement, found by its
# line, which must stay unique and ASCII-only.
import json
from psycopg2 import sql

from odoo import fields, http, models
from odoo.http import request
from odoo.tools import SQL

ORDERS = {"name": "name", "date": "create_date"}
DIRECTIONS = ("asc", "desc")


class SqlText(models.Model):
    _name = "module_for_diagnostics.sql_text"
    _description = "SQL text"

    name = fields.Char()
    note = fields.Text()
    page = fields.Html()
    state = fields.Selection([("a", "A"), ("b", "B")])
    count = fields.Integer()
    partner_id = fields.Many2one("res.partner")
    partner_name = fields.Char(related="partner_id.name")
    model_id = fields.Many2one("ir.model")
    model_name = fields.Char(related="model_id.model")
    model_title = fields.Char(related="model_id.name")
    query = fields.Text()

    def inserted(self):
        cr = self.env.cr
        self.env.cr.execute(f"i1 = '{self.name}'")
        self.env.cr.execute("i2 = %s", (self.name,))
        self._cr.execute("i3 = '%s'" % self.name)
        self._cr.execute("i4 = '%s' %d" % (self.note, self.count))
        cr.execute("i5 = '{}'".format(self.page))
        cr.execute("i6 = '" + self.name + "'")
        cr.execute(f'i7 ORDER BY "{self.name}"')
        cr.execute(f"i8 = '{self.state}' {self.count} {self.id} {self.ids}")
        cr.execute(f"i9 FROM {self._table} {self._order}")
        cr.execute("i10 = %(n)s" % {"n": self.name})
        cr.execute("i11 IN (%s)" % ",".join(self.mapped("name")))
        cr.execute("i12 IN (%s)" % ",".join(r.name for r in self))
        cr.execute("i13 IN (%s)" % ",".join(str(r.count) for r in self))
        cr.execute("i14 = '%s'" % self.partner_id.name.strip().lower())
        cr.execute("i15 = '%s'" % self.partner_name)
        cr.execute(self.query)
        cr.executemany(f"i16 {self.name}", [(1,)])
        cr.mogrify(f"i17 {self.name}", (1,))
        cr.execute(cr.mogrify("i18 = %s", (self.name,)))
        cr.execute(f"i19 = '{self['name']}'")
        cr.execute("i20 %s" % (self.name or "id"))
        cr.execute("i21 = '%s'" % json.loads(self.name))
        cr.execute(f"i22 = {self.name:d}")
        cr.execute("i24 IN (%s)" % ",".join(self.mapped("partner_id.name")))
        cr.execute("i25 = '%s'" % self.env.user.name)

    def checked_names(self):
        cr = self.env.cr
        cr.execute(f"n1 FROM {self.model_id.model}")
        cr.execute(f"n2 FROM {self.model_name}")
        cr.execute(f"n3 = '{self.model_id.name}'")
        cr.execute(f"n4 = '{self.model_title}'")
        field = self.env["ir.model.fields"].browse(1)
        cr.execute(f"n5 {field.name} {field.model} {field.relation} {field.relation_table}")
        cr.execute(f"n6 {field.field_description}")
        cr.execute(f"n7 {self.env['res.lang'].browse(1).code}")

    def classes(self):
        SQL("s1 = %s", self.name)
        SQL(f"s2 = {self.name}")
        SQL(self.name)
        SQL("s3 = %s", SQL.identifier(self.name))
        sql.SQL("s4 = {}").format(sql.Identifier(self.name))
        sql.SQL(f"s5 = {self.name}")
        self.env.cr.execute(sql.SQL("s6 = {}").format(sql.Literal(self.name)))
        self.env.cr.execute(SQL("s7 = %s", self.name))

    def variables(self, flag):
        cr = self.env.cr
        query = "v1 = '%s'" % self.name
        cr.execute(query)
        parts = ["v2"]
        parts.append("a = '%s'" % self.name)
        cr.execute(" AND ".join(parts))
        text = "v3"
        text += f" AND x = '{self.name}'"
        cr.execute(text)
        where = "v4"
        if flag:
            where = "v4 = '%s'" % self.note
        cr.execute(where)
        where = "v5"
        cr.execute(where, (flag,))
        values = {"name": self.name, "id": self.id}
        cr.execute("v6 %s" % values["id"])
        cr.execute("v7 %s" % values["name"])
        cr.execute("v8 %(id)s" % values)
        cr.execute("v9 %(name)s" % values)
        cr.execute("v10 %(name)s", values)
        flag.execute(f"v16 = '{self.name}'")
        cursor = self.env.cr
        cursor.execute(f"v11 {self.name}")
        first, second = self.name, self.count
        cr.execute(f"v12 {second}")
        cr.execute(f"v13 {first}")
        for record in self:
            cr.execute(f"v14 {record.name}")
        late = ""
        for record in self:
            cr.execute(f"v15 {late}")
            late = "'%s'" % record.name

    def comments(self):
        cr = self.env.cr
        cr.execute(f"c1 {self.name}")  # pylint: disable=sql-injection
        cr.execute(f"c2 {self.name}")  # noqa: S608
        cr.execute(f"c3 {self.name}")  # pylint: disable=no-member
        if self.count:
            # pylint: disable=sql-injection
            cr.execute(f"c4 {self.name}")
            cr.execute(f"c5 {self.name}")
        cr.execute(f"c6 {self.name}")


class SqlController(http.Controller):

    @http.route("/find", type="http", auth="public")
    def find(self, q, page=1, **kw):
        cr = request.env.cr
        request.env.cr.execute("b1 = '%s'" % q)
        request.env.cr.execute("b2 = %s", (q,))
        cr.execute(f"b3 {kw['x']}")
        cr.execute("b4 %s" % kw.get("x"))
        cr.execute("b5 %s" % (q or "id"))
        cr.execute(f"b6 {int(page)}")
        cr.execute("b7 LIMIT %d" % page)
        cr.execute(f"b8 {str(q)}")
        cr.execute(q)
        cr.execute(f"b9 {ORDERS.get(q, 'id')}")
        cr.execute(f"b10 {ORDERS[q]}")
        cr.execute(f"b11 {ORDERS.get(q, q)}")
        cr.execute("b12 %s" % (q if q in DIRECTIONS else "asc"))
        cr.execute("b13 %s" % (page if q in DIRECTIONS else "asc"))
        cr.execute(f"b14 {request.params['x']}")
        cr.execute(f"b15 {request.httprequest.args.get('x')}")
        cr.execute(f"b16 {request.httprequest.get_data()}")
        cr.execute(f"b17 {request.get_json_data()['x']}")
        cr.execute(f"b18 {request.env.uid}")
        SQL("b19 = %s", q)
        cr.execute(f"b20 {request.httprequest.headers['X']}")

    @http.route(["/a/<int:number>", "/a/<int:number>/<string:text>"])
    def addresses(self, number, text="", ratio=0):
        request.env.cr.execute(f"r1 {number}")
        request.env.cr.execute(f"r2 {text}")

    @http.route('/p/<model("res.partner"):partner>')
    def records(self, partner):
        request.env.cr.execute(f"r3 {partner.id}")
        request.env.cr.execute(f"r4 {partner.name}")
        request.env.cr.execute(f"r5 {partner}")

    @http.route("/checks")
    def checks(self, a, b, c, d, e, f, g, h):
        cr = request.env.cr
        if a not in ("asc", "desc"):
            raise ValueError()
        cr.execute(f"k1 {a}")
        if b not in DIRECTIONS:
            b = "asc"
        cr.execute(f"k2 {b}")
        assert c in ORDERS
        cr.execute(f"k3 {c}")
        if d in ("asc", "desc"):
            cr.execute(f"k4 {d}")
        cr.execute(f"k5 {d}")
        if self:
            e = int(e)
        cr.execute(f"k6 {e}")
        f = int(f)
        cr.execute(f"k7 {f}")
        if g not in ("asc", "desc"):
            return
        cr.execute(f"k8 {g}")
        if h not in ("asc", "desc") and a:
            return
        cr.execute(f"k9 {h}")

    @http.route("/flows")
    def flows(self, a, b, c, d):
        cr = request.env.cr
        try:
            a = int(a)
        except ValueError:
            a = 0
        cr.execute(f"f1 {a}")
        try:
            b = int(b)
        except ValueError:
            pass
        cr.execute(f"f2 {b}")
        while c not in ("x", "y"):
            c = "x"
        cr.execute(f"f3 {c}")
        match d:
            case "x" | "y":
                cr.execute(f"f4 {d}")
            case _:
                cr.execute(f"f5 {d}")
        cr.execute("f6 %s" % " ".join(f"{x}" for x in d.split()))
        cr.execute("f7 %s" % " ".join(x for x in d.split() if x in DIRECTIONS))
        cr.execute("f8 %s" % " ".join(map(str, map(int, d))))

    def helper(self, q):
        request.env.cr.execute(f"h1 {q}")


class SqlControllerChild(SqlController):

    @http.route()
    def addresses(self, number, text="", ratio=0):
        request.env.cr.execute(f"o1 {number}")
        request.env.cr.execute(f"o2 {text}")
