from odoo import fields, models


class HoverChainProbe(models.Model):
    _name = "module_1.hover_chain_probe"
    _description = "Hover chain probe"

    partner_id = fields.Many2one("res.partner")
    parent_id = fields.Many2one("module_1.hover_chain_probe")

    def chain(self):
        name = self.partner_id.country_id.name
        names = self.mapped("partner_id.country_id.name")
        return name, names, self.parent_id.partner_id
