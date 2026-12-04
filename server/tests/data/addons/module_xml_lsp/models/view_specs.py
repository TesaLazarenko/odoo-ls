from odoo import fields, models


class ViewSpecDoc(models.Model):
    _name = 'xml_lsp.vs.doc'
    _description = 'Document'

    vs_mark = fields.Char()
    line_ids = fields.One2many('xml_lsp.vs.line', 'doc_id')

    def vs_open(self):
        return True

    def vs_close(self):
        return True

    def vs_later(self):
        return True


class ViewSpecLine(models.Model):
    _name = 'xml_lsp.vs.line'
    _description = 'Line'

    vs_mark = fields.Char()
    vs_lmark = fields.Char()
    name = fields.Char()
    doc_id = fields.Many2one('xml_lsp.vs.doc')
