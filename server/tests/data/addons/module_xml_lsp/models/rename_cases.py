# Where a renamed name stands, asserted by tests/odoo/test_xml_lsp.rs (test_rename_positions).
from odoo import fields, models


class XmlLspRename(models.Model):
    _name = 'xml_lsp.rename'
    _description = 'Rename cases'

    code = fields.Char()
    parent_id = fields.Many2one('xml_lsp.rename')

    def use(self):
        cyrillic = 'Сума' + self.code
        emoji = '😀' + self.code
        chained = self.parent_id.parent_id.code
        spread = (self
                  .sudo()
                  .code)
        return cyrillic, emoji, chained, spread
