from odoo import Command, api, fields, models
from odoo.tools import convert_file


class RefOrder(models.Model):
    _name = 'xml_lsp.ref.order'
    _description = 'Order'
    _rec_name = 'order_mark'
    _rec_names_search = ['order_mark', 'parent_id.order_mark']

    order_mark = fields.Char(groups='base.group_user,module_xml_lsp.group_mark')
    parent_id = fields.Many2one('xml_lsp.ref.order')
    line_ids = fields.One2many('xml_lsp.ref.line', 'order_id')
    tmpl_id = fields.Many2one('xml_lsp.ref.tmpl')

    def strings(self):
        for record in self:
            record['order_mark'] = record.read(['order_mark'])
            record.write({'order_mark': 1, 'line_ids': [(0, 0, {'line_mark': 2}), Command.create({'line_mark': 3, 'order_id': 1})]})
            record.env['xml_lsp.ref.line'].search_read([], ['line_mark'])
            record.flush_recordset(fnames=['order_mark'])
        return {'order_marks': self.env.user.has_groups('module_xml_lsp.group_mark,!base.group_user')}


class RefLine(models.Model):
    _name = 'xml_lsp.ref.line'
    _description = 'Line'

    line_mark = fields.Char(related='order_id.order_mark')
    order_id = fields.Many2one('xml_lsp.ref.order')


class RefTemplate(models.Model):
    _name = 'xml_lsp.ref.tmpl'
    _description = 'Template'

    both_mark = fields.Char()


class RefProduct(models.Model):
    _name = 'xml_lsp.ref.product'
    _description = 'Product'
    _inherits = {'xml_lsp.ref.tmpl': 'tmpl_id'}

    tmpl_id = fields.Many2one('xml_lsp.ref.tmpl', required=True)
    both_mark = fields.Char()

    @api.depends('both_mark', 'tmpl_id.both_mark')
    def _compute_mark(self):
        for record in self:
            record.both_mark = record.tmpl_id.both_mark


class RefSale(models.Model):
    _name = 'xml_lsp.ref.sale'
    _description = 'Sale'
    _inherits = {'xml_lsp.ref.order': 'order_id'}

    order_id = fields.Many2one('xml_lsp.ref.order', required=True, ondelete='cascade')


def load_converted(env):
    convert_file(env, 'module_xml_lsp', 'data/converted_cases.xml', {})
