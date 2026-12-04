from odoo import fields, models


class ViewPlaceDocMore(models.Model):
    _inherit = 'xml_lsp.vp.doc'

    vp_more = fields.Char(compute='_compute_vp', search="_compute_vp")
