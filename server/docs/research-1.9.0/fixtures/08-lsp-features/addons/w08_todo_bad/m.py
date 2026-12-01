from odoo import models


class W08Bad(models.Model):
    _name = 'w08.bad'
    _description = 'Bad'
    _inherit = 'w08.missing.model'
