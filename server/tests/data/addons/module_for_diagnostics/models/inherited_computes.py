# A compute method may set the fields of the models its model inherits, when those declare it as their compute,
# asserted by tests/diagnostics/inherited_computes.rs: one case per line, which must stay unique and ASCII-only.
from odoo import fields, models


class InheritedComputesMixin(models.AbstractModel):
    _name = 'inherited_computes.mixin'
    _description = 'Inherited Computes Mixin'

    rate = fields.Float(compute='_compute_rate')
    rate_debit = fields.Float(compute='_compute_rate')


class InheritedComputesLine(models.Model):
    _name = 'inherited_computes.line'
    _description = 'Inherited Computes Line'
    _inherit = ['inherited_computes.mixin']

    own_rate = fields.Float(compute='_compute_rate')
    unrelated = fields.Float()

    def _compute_rate(self):
        for rec in self:
            rec.rate = 1
            (rec.rate_debit, rec.own_rate) = (2, 3)
            rec.unrelated = 4
