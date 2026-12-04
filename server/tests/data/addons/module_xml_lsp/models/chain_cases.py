# fields used through `_inherits`, a mixin and relations, in `chain_uses.py`
from odoo import fields, models


class ChainTemplate(models.Model):
    _name = 'xml_lsp.chain.tmpl'
    _description = 'Template'

    tmpl_mark = fields.Char()


class ChainMixin(models.AbstractModel):
    _name = 'xml_lsp.chain.mixin'
    _description = 'Mixin'

    mixin_mark = fields.Char()


class ChainProduct(models.Model):
    _name = 'xml_lsp.chain.product'
    _inherit = 'xml_lsp.chain.mixin'
    _description = 'Product'
    _inherits = {'xml_lsp.chain.tmpl': 'tmpl_id'}

    tmpl_id = fields.Many2one('xml_lsp.chain.tmpl', required=True, ondelete='cascade')
    own_mark = fields.Char()


class ChainOrder(models.Model):
    _name = 'xml_lsp.chain.order'
    _description = 'Order'

    product_id = fields.Many2one('xml_lsp.chain.product')
