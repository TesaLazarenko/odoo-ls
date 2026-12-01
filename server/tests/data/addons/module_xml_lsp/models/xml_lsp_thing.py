from odoo import api, fields, models


class XmlLspThing(models.Model):
    _name = 'xml_lsp.thing'
    _description = 'Thing'

    name = fields.Char()
    partner_id = fields.Many2one('res.partner')
    line_ids = fields.One2many('xml_lsp.thing.line', 'thing_id')
    total = fields.Integer(compute='_compute_total', store=True)
    secret = fields.Char(groups='module_xml_lsp.group_xml_lsp')

    @api.depends('line_ids.qty')
    def _compute_total(self):
        for rec in self:
            rec.total = sum(rec.line_ids.mapped('qty'))

    def action_confirm(self):
        if self.env.user.has_group('module_xml_lsp.group_xml_lsp'):
            return self.search([('partner_id.name', '=', self.name)])
        return self.env['xml_lsp.thing']

    def probe_strings(self):
        names = self.mapped('line_ids.name')
        big = self.line_ids.filtered('qty')
        ordered = self.line_ids.sorted('qty')
        by_thing = self.line_ids.grouped('thing_id')
        groups = self.read_group([], ['total:sum'], ['partner_id'])
        aggregates = self._read_group([], ['partner_id'], ['total:sum'])
        paths = self.mapped('line_ids.qty')
        return names, big, ordered, by_thing, groups, aggregates, paths

    def probe_with(self):
        with self.env.cr.savepoint():
            self.name = 'x'


class XmlLspThingLine(models.Model):
    _name = 'xml_lsp.thing.line'
    _description = 'Thing line'

    name = fields.Char()
    qty = fields.Integer()
    thing_id = fields.Many2one('xml_lsp.thing')
