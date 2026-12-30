# Names of fields, values and domains given to the methods of the ORM, asserted by tests/diagnostics/orm_call_args.rs:
# one case per statement, found by its line, which must stay unique and ASCII-only.
from odoo import fields, models


class OrmCallArgs(models.Model):
    _name = "module_for_diagnostics.orm_call_args"
    _description = "Arguments of the methods of the ORM"

    name = fields.Char()
    price = fields.Float()
    count = fields.Integer()
    day = fields.Date()
    state = fields.Selection([("draft", "Draft"), ("done", "Done")])
    partner_id = fields.Many2one("res.partner")
    child_ids = fields.One2many("module_for_diagnostics.orm_call_args", "parent_id")
    parent_id = fields.Many2one("module_for_diagnostics.orm_call_args")

    def field_names(self, given):
        self.mapped("name")
        self.mapped("partner_id.email")
        self.mapped(given)
        self.mapped("nmae")
        self.mapped("partner_id.emial")
        self.filtered("prise")
        self.read(["name", "stat"])
        self.search_read([], ["conut"])
        self.read(["name", "price"])
        self._read_group([], ["partner_id"], ["price:sum"])
        self._read_group([], ["partnr_id"], ["price:sum"])
        self._read_group([], ["partner_id"], ["price:summ"])

    def values_in_variables(self):
        good = {"name": "a", "price": 1.0}
        self.create(good)
        bad = {"nmae": "a"}
        self.create(bad)
        self.write({"child_ids": [(0, 0, {"name": "a"})]})
        self.write({"child_ids": [(0, 0, {"naem": "a"})]})
        self.write({"child_ids": [(9, 0, 0)]})

    def domains(self, given):
        self.search([("price", "=", 5)])
        self.search([("price", "=", given)])
        self.search([("price", "=", "abc")])
        self.search([("day", "=", "2024-02-30")])
        self.search([("day", "=", "2024-02-28")])
        domain = [("prcie", "=", 5)]
        self.search(domain)
        other = [("price", ">", 5)]
        self.search(other + [("cuont", "=", 5)])
        self.search(other + [("count", "=", 5)])

    def members(self):
        self.filtered(lambda record: record.partner_id)
        self.filtered(lambda record: record.partnre_id)
        self.child_ids.sorted(key=lambda record: record.partner_id.emali)
        for child in self.child_ids:
            child.name = "a"
            child.naame = "a"
        self.env.user.has_group("base.group_user")
        self.env.user.has_group("base.group_usr")

    def changed_variables(self):
        partner = self.env["res.partner"]
        kept = {"name": "a", "not_a_field_1": 1}
        kept = {key: value for key, value in kept.items() if key in partner._fields}
        partner.create(kept)
        popped = {"name": "a", "not_a_field_2": 1}
        taken = popped.pop("not_a_field_2")
        partner.create(popped)
        cleaned = {"name": "a", "not_a_field_3": taken}
        self._clean(cleaned)
        partner.create(cleaned)
        more = {"name": "a", "not_a_field_4": 1}
        more = dict(more, email="b")
        partner.create(more)
        with self.assertRaises(ValueError):
            partner.mapped("not_a_field_5")

    def only_here(self):
        return super().only_here()


class OrmFieldParameters(models.Model):
    _name = "module_for_diagnostics.orm_field_parameters"
    _description = "Parameters of fields"

    currency_id = fields.Many2one("res.currency")
    amount = fields.Monetary(currency_field="currency_id")
    amount_typo = fields.Monetary(currency_field="curency_id")
    partner_id = fields.Many2one("res.partner", ondelete="cascade")
    partner_typo_id = fields.Many2one("res.partner", ondelete="cascad")
    partner_upper_id = fields.Many2one("res.partner", ondelete="CASCADE")
    good_ids = fields.Many2many("res.partner", "good_rel", domain="[('name', '=', partner_id)]")
    wrong_id = fields.Many2one("res.partner", domain="[('naem', '=', partner_id)]")
    list_id = fields.Many2one("res.partner", domain=[("nmea", "=", "a")])


class OrmNamedMembers(models.Model):
    _name = "module_for_diagnostics.orm_named_members"
    _description = "Names of members in strings"

    size = fields.Integer()

    def go(self):
        optional = (
            "listed_member",
        )
        if any(name in self._fields for name in optional):
            self.listed_member
        self.mapped("typo_member")
        self.typo_member
