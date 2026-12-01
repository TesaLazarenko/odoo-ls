from odoo import models


class Helper:
    def helper_m(self, a):
        return a


class W08ThingHelper(models.Model, Helper):
    _inherit = 'w08.thing'
