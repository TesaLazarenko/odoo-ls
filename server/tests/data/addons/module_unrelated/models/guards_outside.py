# A model of a module outside the dependencies of `module_for_diagnostics`, used by its `guards.py`.
from odoo import models


class GuardsOutside(models.Model):
    _name = 'guards.outside'
    _description = 'Guards Outside'


class GuardsOutsideKeys(models.Model):
    _inherit = 'guards.outside'

    def write(self, vals):
        vals.pop('guards_outside_key', None)
        return super().write(vals)
