from odoo import fields, models


class FieldLambdas(models.Model):
    _name = 'diagnostics.field.lambdas'

    name = fields.Char()
    direct = fields.Char(default=lambda self: self.search([('direct_unknown', '=', 1)]) and 'x')
    comprehension = fields.Char(default=lambda self: [r.search([('comprehension_unknown', '=', 1)]) for r in self] and 'x')
