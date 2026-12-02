# Lambdas, comprehensions and names of handlers, asserted by tests/odoo/test_xml_lsp.rs.
from odoo import fields, models


class XmlLspLambda(models.Model):
    _name = 'xml_lsp.lambda'
    _description = 'Lambda cases'

    code = fields.Char()
    title = fields.Char()
    qty = fields.Integer()
    parent_id = fields.Many2one('xml_lsp.lambda')
    child_ids = fields.One2many('xml_lsp.lambda', 'parent_id')

    classes = [c for c in (int, str)]

    def receivers(self):
        chain = self.filtered(lambda r: r.code).mapped(lambda t: t.code)
        first = self.sorted(lambda r: r.code)[0].code
        by_code = {r.code: r for r in self.filtered(lambda r: r.code)}
        return chain, first, by_code

    def target_method(self):
        return True

    def in_comprehension(self):
        return [child.target_method() for child in self.child_ids]

    def first_iterable(self, line):
        line = self
        return [line.title for line in line.child_ids]

    def handler(self):
        e = self
        try:
            e.target_method()
        except KeyError as e:
            print(e)
        return 1

    def completions(self):
        self.sorted(key=lambda r: (r.titl, r.qty))
        self.filtered(lambda r: r.title == 'cod')
        self.mapped('cod')
