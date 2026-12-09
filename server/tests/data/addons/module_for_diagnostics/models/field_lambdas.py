from odoo import fields, models


class FieldLambdas(models.Model):
    _name = 'diagnostics.field.lambdas'

    name = fields.Char()
    direct = fields.Char(default=lambda self: self.search([('direct_unknown', '=', 1)]) and 'x')
    comprehension = fields.Char(default=lambda self: [r.search([('comprehension_unknown', '=', 1)]) for r in self] and 'x')
    nested = fields.Char(default=lambda self: self.filtered(lambda r: r.search([('nested_unknown', '=', 1)])) and 'x')
    nested_chain = fields.Char(default=lambda self: self.search([]).sorted(lambda r: r.search([('chain_unknown', '=', 1)])) and 'x')
    nested_valid = fields.Char(default=lambda self: self.filtered(lambda r: r.search([('name', '=', 'x')])) and 'x')


class FieldLambdasInherit(models.Model):
    _inherit = 'diagnostics.field.lambdas'

    nested_inherit = fields.Char(default=lambda self: self.mapped(lambda r: r.search([('inherit_unknown', '=', 1)])) and 'x')
