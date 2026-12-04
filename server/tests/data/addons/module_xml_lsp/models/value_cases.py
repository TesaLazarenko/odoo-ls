# a field is named by the first item of a leaf of a domain, the keys of values and the parameters of fields, on the
# model they are of: a value spelled as it is another thing
from odoo import fields, models


class ValueLine(models.Model):
    _name = 'xml_lsp.value.line'
    _description = 'Line'

    value_mark = fields.Char()
    order_id = fields.Many2one('xml_lsp.value.order')


class ValueOrder(models.Model):
    _name = 'xml_lsp.value.order'
    _description = 'Order'

    value_mark = fields.Char()
    coin_id = fields.Many2one('res.currency')
    amount = fields.Monetary(currency_field='coin_id')
    state = fields.Selection([('value_mark', 'value_mark'), ('done', 'Done')], default=lambda self: self._default_state())
    line_ids = fields.One2many('xml_lsp.value.line', 'order_id', domain=[('value_mark', '!=', 'value_mark')])
    more_ids = fields.One2many('xml_lsp.value.line', 'order_id', domain="[('value_mark', '=', value_mark)]")
    any_ids = fields.Many2many('xml_lsp.value.line', domain=lambda self: [('value_mark', '=', self.value_mark)])

    def _default_state(self):
        return 'done'

    def values(self):
        self.search([('state', '=', 'value_mark'), ('state', 'in', ['value_mark', 'done']), ('value_mark', '=', 1)])
        self.search([('line_ids', 'any', [('value_mark', '=', 1)]), '|', ('more_ids', 'not any', [('order_id.value_mark', '=', 1)])])
        self.new({'value_mark': 'value_mark'})
        self.copy({'value_mark': self._fields['value_mark']})
        self.line_ids.mark_value(value_mark=self.value_mark)
        return dict(value_mark=1), getattr(self, 'value_mark')

    def act_value(self):
        return {'type': 'ir.actions.act_window', 'domain': [('id', '=', 1)]}


class ValueLineMethods(models.Model):
    _inherit = 'xml_lsp.value.line'

    def mark_value(self, value_mark=None):
        return value_mark


class ValueInherits(models.Model):
    _name = 'xml_lsp.value.inherits'
    _description = 'Inherits'
    _inherits = {'xml_lsp.value.order': 'kept_id'}

    kept_id = fields.Many2one('xml_lsp.value.order', required=True, ondelete='cascade')


class OneWord(models.Model):
    _name = 'xmllspword'
    _description = 'xmllspword'

    xmllspword = fields.Selection([('xmllspword', 'Word')], default='xmllspword')
    word_id = fields.Many2one('xmllspword')

    def words(self, vals):
        self.env['xmllspword'].search([('xmllspword', '=', 'xmllspword')]).write({'xmllspword': 'xmllspword'})
        return vals['xmllspword'], self.xmllspword == 'xmllspword'
