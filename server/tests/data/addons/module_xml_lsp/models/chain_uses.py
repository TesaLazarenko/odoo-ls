from odoo import api, fields, models


class ChainLine(models.Model):
    _name = 'xml_lsp.chain.line'
    _description = 'Line'

    order_id = fields.Many2one('xml_lsp.chain.order')
    tmpl_text = fields.Char(related='order_id.product_id.tmpl_mark')
    mixin_text = fields.Char(related='order_id.product_id.mixin_mark')
    own_text = fields.Char(related='order_id.product_id.own_mark')

    @api.depends('order_id.product_id.tmpl_mark', 'order_id.product_id.mixin_mark', 'order_id.product_id.own_mark')
    def use(self):
        for line in self:
            product = line.order_id.product_id
            if product and not product.tmpl_mark and not product.mixin_mark and not product.own_mark:
                continue
        self.filtered(lambda line: line.order_id.product_id.tmpl_mark or line.order_id.product_id.mixin_mark or line.order_id.product_id.own_mark)
        self.env['xml_lsp.chain.order'].search([('product_id.tmpl_mark', '=', 1), ('product_id.mixin_mark', '=', 1), ('product_id.own_mark', '=', 1)])
        self.env['xml_lsp.chain.order'].mapped('product_id.tmpl_mark')
        self.env['xml_lsp.chain.order'].mapped('product_id.mixin_mark')
        return self.env['xml_lsp.chain.order'].mapped('product_id.own_mark')
