# The methods of an abstract model run on the concrete models that inherit it, which add the fields they use,
# asserted by tests/diagnostics/abstract_fields.rs: one case per line, which must stay unique and ASCII-only.
from odoo import api, fields, models


class AbstractFieldsMixin(models.AbstractModel):
    _name = 'abstract_fields.mixin'
    _description = 'Abstract Fields Mixin'

    total = fields.Integer(compute='_compute_total')

    @api.depends('wheel_ids', 'total')
    def _compute_total(self):
        for record in self:
            record.total = 0

    def abstract_search(self):
        return self.search([('is_company', '=', True)])

    def abstract_search_nowhere(self):
        return self.search([('no_model_has_it', '=', 'line')])


class AbstractFieldsConcrete(models.Model):
    _name = 'abstract_fields.concrete'
    _description = 'Abstract Fields Concrete'

    amount = fields.Integer(compute='_compute_amount')

    @api.depends('concrete_line_ids')
    def _compute_amount(self):
        for record in self:
            record.amount = 0

    def concrete_search(self):
        return self.search([('concrete_display_type', '=', 'line')])
