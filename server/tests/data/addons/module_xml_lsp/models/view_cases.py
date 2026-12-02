# Models of views/xml_lsp_view_cases.xml, asserted by tests/odoo/test_xml_lsp.rs (test_rename_in_views).
from odoo import fields, models


class XmlLspMixin(models.AbstractModel):
    _name = 'xml_lsp.mixin'
    _description = 'Mixin'

    mixf = fields.Char()

    def mixgo(self):
        return True


class XmlLspOwner(models.Model):
    _name = 'xml_lsp.owner'
    _inherit = ['xml_lsp.mixin']
    _description = 'Owner'

    name = fields.Char()
    code = fields.Char()
    partner_id = fields.Many2one('res.partner')
    line_ids = fields.One2many('xml_lsp.owner.line', 'owner_id')

    def go(self):
        return True


class XmlLspOwnerLine(models.Model):
    _name = 'xml_lsp.owner.line'
    _description = 'Owner line'

    name = fields.Char()
    lcode = fields.Char()
    owner_id = fields.Many2one('xml_lsp.owner')

    def lgo(self):
        return True


class XmlLspChild(models.Model):
    _name = 'xml_lsp.child'
    _inherits = {'xml_lsp.owner': 'owner_id'}
    _description = 'Child'

    owner_id = fields.Many2one('xml_lsp.owner', required=True, ondelete='cascade')
