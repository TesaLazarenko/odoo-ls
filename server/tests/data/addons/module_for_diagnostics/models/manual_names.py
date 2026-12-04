# Models and fields named `x_...` are created in the database (manual), asserted by
# tests/diagnostics/manual_names.rs: one case per line, which must stay unique and ASCII-only.
from odoo import api, fields, models


class ManualNames(models.Model):
    _name = 'manual_names.record'
    _description = 'Manual Names'

    name = fields.Char()
    partner_ref = fields.Char(related='x_parent_id.name')
    partner_code = fields.Char(related='partner_id.x_code')
    typo_code = fields.Char(related='partnr_id.x_code')
    partner_id = fields.Many2one('res.partner')
    manual_link_id = fields.Many2one('x_manual_model')
    total = fields.Integer(compute='_compute_total')

    @api.depends('x_amount', 'name')
    def _compute_total(self):
        for record in self:
            record.total = 0

    @api.depends('partner_id.x_amount', 'partner_id.parent_id.x_amount')
    def _compute_partner(self):
        pass

    @api.depends('partner_id.parnt_id.x_amount')
    def _compute_typo(self):
        pass

    @api.onchange('x_flag')
    def _onchange_flag(self):
        pass

    def manual_names(self):
        self.create({'name': 'a', 'x_custom': 1})
        self.env['x_custom_model'].search([('x_name', '=', 'a')])
        self.search([('x_amount', '>', 0)], order='x_amount desc')
        self.create({'y_unknown': 1})
        self.env['y_unknown_model'].search([])
        self.search([('y_amount', '>', 0)])
        self.env['bike_parts.wheel'].write({'x_wheel_custom': 1})
