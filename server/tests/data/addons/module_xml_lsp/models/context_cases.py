# The keys `default_<field>` of contexts, with views/context_cases.xml, asserted by tests/odoo/test_context_keys.rs.
from odoo import fields, models


class XmlLspCtxMixin(models.AbstractModel):
    _name = 'xml_lsp.ctx.mixin'
    _description = 'Mixin'

    ctx_mixed = fields.Char()


class XmlLspCtxBase(models.Model):
    _name = 'xml_lsp.ctx.base'
    _description = 'Base'

    ctx_code = fields.Char()


class XmlLspCtxOrder(models.Model):
    _name = 'xml_lsp.ctx.order'
    _inherit = ['xml_lsp.ctx.mixin']
    _inherits = {'xml_lsp.ctx.base': 'base_id'}
    _description = 'Order'

    ctx_amount = fields.Integer()
    default_ctx_amount = fields.Integer()
    res_model = fields.Char()
    base_id = fields.Many2one('xml_lsp.ctx.base', required=True, ondelete='cascade')
    line_ids = fields.One2many('xml_lsp.ctx.line', 'order_id')

    def ctx_open(self):
        return self.with_context(default_ctx_amount=0)

    def copy(self, default=None):
        return super(XmlLspCtxOrder, self.with_context(default_ctx_amount=8)).copy(default)

    def ctx_post(self):
        return super(XmlLspCtxOrder, self.with_context(default_ctx_amount=119)).ctx_post()


class XmlLspCtxLine(models.Model):
    _name = 'xml_lsp.ctx.line'
    _description = 'Line'

    ctx_amount = fields.Integer()
    ctx_only_line = fields.Integer()
    order_id = fields.Many2one('xml_lsp.ctx.order')


class XmlLspCtxUses(models.Model):
    _name = 'xml_lsp.ctx.uses'
    _description = 'Uses'

    order_id = fields.Many2one('xml_lsp.ctx.order', context={'default_ctx_amount': 9})

    def forms(self, ctx):
        order = self.env['xml_lsp.ctx.order']
        order.with_context(default_ctx_amount=1).create({})
        order.with_context({'default_ctx_amount': 2, 'lang': 'en_US'}).new({})
        self.order_id.with_context(dict(ctx, default_ctx_amount=3)).copy()
        order.with_context({**ctx, 'default_ctx_amount': 4}).create({'default_ctx_amount': 400})
        order.with_context(**{'default_ctx_amount': 5}).sudo().with_context(lang='en_US').create({})
        order.with_context(ctx or {'default_ctx_amount': 6}, default_ctx_mixed='a', default_ctx_code='b').default_get([])
        order.with_context({'default_ctx_amount.color': 10}).name_create('x')
        order.with_context(lang='їжак €𝄞', default_ctx_amount=18).create({})
        self.plain(order.with_context(default_ctx_amount=19))
        orders = order.with_context(default_ctx_amount=25)
        orders.create({})
        orders.sudo().new({})
        self.env['xml_lsp.ctx.line'].with_context(default_ctx_amount=50).create({})
        order.with_context(default_default_ctx_amount=60).create({})
        return {
            'type': 'ir.actions.act_window',
            'res_model': 'xml_lsp.ctx.order',
            'context': {'default_ctx_amount': 7, 'default_res_model': 'xml_lsp.ctx.line'},
        }

    def local_forms(self):
        ctx = {'default_ctx_amount': 20}
        ctx = dict(ctx, default_ctx_amount=21)
        ctx.update({'default_ctx_amount': 22})
        ctx['default_ctx_amount'] = 23
        ctx |= {'default_ctx_amount': 26}
        ctx.setdefault('default_ctx_amount', 27)
        found = 'default_ctx_amount' in ctx or 28
        if ctx.get('default_ctx_amount', 29) and ctx.get('lang'):
            self.order_id.with_context(ctx).sudo().create({})
        if found and ctx['default_ctx_amount'] == 24:
            self.env['xml_lsp.ctx.order'].with_context(**ctx).new({})
        return {'res_model': 'xml_lsp.ctx.order', 'context': ctx}

    def local_action(self):
        action = {'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 17}}
        action['name'] = 'Orders'
        return action

    # from here on the keys name no field that is known

    def others(self, unknown, model, ctx):
        order = self.env['xml_lsp.ctx.order']
        self.with_context(default_ctx_amount=101).create({})
        unknown.with_context(default_ctx_amount=102).create({})
        order.with_context(search_default_ctx_amount=103, default_ctx_only_line=1).create({})
        order.with_context({'context': {'default_ctx_amount': 104}}).create({})
        order.with_context(default_ctx_amount=105).env['xml_lsp.ctx.line'].create({})
        self.plain(default_ctx_amount=106)
        dict(default_ctx_amount=107)
        order.with_context({'default_' 'ctx_amount': 109}).create({})
        return {'res_model': model, 'context': {'default_ctx_amount': 108}}

    def plain(self, default_ctx_amount=0):
        return default_ctx_amount

    def other_methods(self):
        order = self.env['xml_lsp.ctx.order']
        order.with_context(default_ctx_amount=110).ctx_open()
        order.with_context(default_ctx_amount=111).sudo().ctx_open().create({})
        order.with_context(default_ctx_amount=112).line_ids.create({})
        (order.with_context(default_ctx_amount=113) or order).ctx_open()
        (order.with_context(default_ctx_amount=114) if order else order).ctx_open()
        for record in order.with_context(default_ctx_amount=115):
            record.ctx_open()

    def held_records(self):
        orders = self.order_id.with_context(default_ctx_amount=116)
        orders.create({})
        orders.ctx_open()
        self = self.order_id.with_context(default_ctx_amount=117)
        self.env['xml_lsp.ctx.line'].create({})

    def held_records_of_inner_function(self):
        orders = self.order_id.with_context(default_ctx_amount=118)
        orders.create({})
        return lambda: orders.ctx_open()

    def unknown_receivers(self, unknown, model):
        (self.order_id if model else unknown).with_context(default_ctx_amount=120).create({})
        records = self.order_id
        if model:
            records = unknown
        records.with_context(default_ctx_amount=121).create({})
        others = self.env['xml_lsp.ctx.order']
        if model:
            others = self.env[model]
        others.with_context(default_ctx_amount=122).create({})

    def local_two_models(self):
        ctx = {'default_ctx_amount': 130}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        self.env['xml_lsp.ctx.line'].with_context(ctx).create({})

    def local_unknown(self, unknown):
        ctx = {'default_ctx_amount': 131}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        unknown.with_context(ctx).create({})

    def local_passed_on(self):
        ctx = {'default_ctx_amount': 132}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        return self.plain(ctx)

    def local_other_method(self):
        ctx = {'default_ctx_amount': 133}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        self.env['xml_lsp.ctx.order'].with_context(ctx).ctx_open()

    def local_copied(self):
        ctx = {'default_ctx_amount': 134}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        self.env['xml_lsp.ctx.line'].with_context(ctx.copy()).create({})

    def local_unpacked_copy(self):
        ctx = {'default_ctx_amount': 135}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        self.env['xml_lsp.ctx.line'].with_context({**ctx.copy()}).create({})

    def local_items(self):
        ctx = {'default_ctx_amount': 136}
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})
        self.env['xml_lsp.ctx.line'].with_context({key: value for key, value in ctx.items()}).create({})

    def local_not_one_word(self):
        ctx = {'default_ctx_amount': 137}
        ctx['default_' 'ctx_amount'] = 2
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})

    def local_only_read(self):
        ctx = dict(self.env.context)
        ctx.pop('default_ctx_amount', 138)
        self.env['xml_lsp.ctx.order'].with_context(ctx).create({})

    def local_of_another_function(self):
        ctx = {'default_ctx_amount': 140}
        ctx.pop('default_ctx_amount', 141)

        def create(ctx):
            return self.order_id.with_context(ctx).create({})
        return create

    def local_of_outer_function(self):
        ctx = {}

        def add():
            ctx['default_ctx_amount'] = 142
            return self.order_id.with_context(ctx).create({})
        self.env['xml_lsp.ctx.line'].with_context(ctx).create({})
        return add

    def local_default_of_inner_function(self):
        ctx = {'default_ctx_amount': 143}
        self.order_id.with_context(ctx).create({})

        def create(ctx=ctx):
            return self.env['xml_lsp.ctx.line'].with_context(ctx).create({})
        return create

    def local_of_lambda(self):
        ctx = {'default_ctx_amount': 144}
        ctx['lang'] = 'en_US'
        return lambda ctx: self.order_id.with_context(ctx).create({})

    def local_actions(self):
        action = {'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 150}}
        action['res_model'] = 'xml_lsp.ctx.line'
        other = {'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 151}}
        other.update({'res_model': 'xml_lsp.ctx.line'})
        return action or other

    def action_of_another(self, action):
        return {'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 152}, **action}
