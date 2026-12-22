from odoo import api, models


class Partner(models.Model):
    _inherit = 'res.partner'

    @api.model
    def _ols_names(self):
        return ['override', *super()._ols_names()]
