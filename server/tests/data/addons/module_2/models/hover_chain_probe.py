from odoo import fields, models


class HoverChainProbe(models.Model):
    _inherit = "module_1.hover_chain_probe"

    # no comodel: the one of the declaration of module_1
    parent_id = fields.Many2one(index=True)

    def parent_partner(self):
        return self.parent_id.partner_id
