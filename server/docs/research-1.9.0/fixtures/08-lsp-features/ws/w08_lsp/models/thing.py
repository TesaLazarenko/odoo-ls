from odoo import api, fields, models


class W08Thing(models.Model):
    _name = 'w08.thing'
    _description = 'Thing'

    name = fields.Char()
    partner_id = fields.Many2one('res.partner')
    line_ids = fields.One2many('w08.thing.line', 'thing_id')
    total = fields.Integer(compute='_compute_total')

    @api.depends('line_ids.qty')
    def _compute_total(self):
        for rec in self:
            rec.total = sum(rec.line_ids.mapped('qty'))

    def action_confirm(self):
        group = self.env.ref('w08_lsp.w08_group')
        return self.search([('partner_id.name', '=', group.name)])


class W08ThingLine(models.Model):
    _name = 'w08.thing.line'
    _description = 'Thing line'

    name = fields.Char()
    qty = fields.Integer()
    thing_id = fields.Many2one('w08.thing')
