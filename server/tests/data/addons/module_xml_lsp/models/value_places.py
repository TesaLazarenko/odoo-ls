# the fields that values, domains and parameters name in other ways
from odoo import Command, fields, models
from odoo.tests.common import TransactionCase


class PlaceLine(models.Model):
    _name = 'xml_lsp.place.line'
    _description = 'Line'

    place_mark = fields.Char()
    place_total = fields.Integer()
    order_id = fields.Many2one('xml_lsp.place.order')


class PlaceOrder(models.Model):
    _name = 'xml_lsp.place.order'
    _description = 'Order'

    place_code = fields.Char()
    place_definition = fields.PropertiesDefinition()
    place_parent_id = fields.Many2one('xml_lsp.place.order')
    place_properties = fields.Properties(definition='place_parent_id.place_definition')
    place_model = fields.Char()
    place_res_id = fields.Many2oneReference(model_field='place_model')
    line_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain="[('place_mark', '=', place_code),"
                                                                        " ('place_mark', '!=', False)]")
    more_ids = fields.One2many('xml_lsp.place.line', 'order_id', domain='[(\'place_mark\', \'=\', place_code)]')

    def write(self, values):
        return super().write(values)

    def use_values(self, flag):
        self.create({'place_code': 1} if flag else {'place_code': 2})
        self.create([{'place_code': 'place_code'}] + [*([{'place_code': 3}] if flag else [])])
        self.create({'line_ids': [Command.clear()] + [Command.create({'place_mark': 1})], **({'place_code': 1} if flag else {})})
        self.line_ids = [Command.create({'place_mark': 'place_mark'})] if flag else [(0, 0, {'place_mark': 1})]
        self.write(values={'place_code': 1})
        self.env['xml_lsp.place.line']._read_group([], ['place_mark'], [], having=[('place_total:sum', '>', 1)])
        return {'place_code': 1}


class PlaceCase(TransactionCase):
    def test_places(self):
        self.assertRecordValues(self.env['xml_lsp.place.order'].search([]), [{'place_code': 'place_code'}])
