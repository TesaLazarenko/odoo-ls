from odoo import models


class Helper:
    def helper_m(self, a):
        return a


class W08TodoExt(models.Model, Helper):
    _inherit = 'w08.todo'

    def own(self):
        return self.helper_m()   # L13 expect OLS01007 (same class)
