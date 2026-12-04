from odoo import Command, fields, models
from odoo.fields import Domain


class ViewPlaceMixin(models.AbstractModel):
    _name = 'xml_lsp.vp.mixin'
    _description = 'Mixin'

    vp_mixed = fields.Char()

    def _compute_vp(self):
        return self.vp_mixed


class ViewPlaceDoc(models.Model):
    _name = 'xml_lsp.vp.doc'
    _inherit = ['xml_lsp.vp.mixin']
    _description = 'Document'

    vp_mark = fields.Char()
    vp_state = fields.Selection([('draft', 'Draft')])
    name = fields.Char()
    line_id = fields.Many2one('xml_lsp.vp.line')
    line_ids = fields.One2many('xml_lsp.vp.line', 'doc_id')

    def vp_act(self):
        self.env['ir.sequence'].next_by_code('xml_lsp.vp.doc')
        self._read_group([], ['vp_mark'], ['id:count'], order='vp_mark desc')
        self.export_data(['vp_mark', 'line_ids/vp_mark'])
        return self.search(Domain('vp_mark', '=', 1) & Domain('line_ids', 'any', [('vp_mark', '=', 2)]))


class ViewPlaceLine(models.Model):
    _name = 'xml_lsp.vp.line'
    _description = 'Line'

    vp_mark = fields.Char()
    doc_id = fields.Many2one('xml_lsp.vp.doc')

    def vp_act(self):
        return Command.clear()

    def vp_fetch(self):
        return self.vp_mark


class ViewPlaceSame(models.Model):
    _name = 'module_xml_lsp.vp_same'
    _description = 'Named as an XML id'

    def use(self):
        return self.env.ref('module_xml_lsp.vp_same'), self.env['module_xml_lsp.vp_same']
