from odoo import api, fields, models


class W08Probe(models.Model):
    _name = 'w08.probe'
    _description = 'Probe'
    _order = 'nam'

    thing_id = fields.Many2one('w08.thing')
    thing_name = fields.Char(related='thing_id.na')
    count = fields.Integer(compute='_compute_co')

    @api.depends('thing_id.tot')
    def _compute_count(self):
        for rec in self:
            rec.count = 0

    def probe(self):
        things = self.env['w08.thing'].search([('par', '=', 1)])
        things.mapped('line_ids.q')
        things.filtered(lambda t: t.tot)
        things.read_group([], ['total:sum'], ['partner_id'])
        things.write({'tot': 1})
        self.env.ref('w08_lsp.w08_menu_root')
        self.env.ref('w08_lsp.report_thing')
        self.env.ref('w08_lsp.w08_m')
        things.action_confirm()
        return things.with_context(default_name='x')


class W08ProbeInherit(models.Model):
    _inherit = 'res.part'
    other_id = fields.Many2one('w08.thi')
