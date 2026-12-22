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

    def ctx_super(self):
        super().with_context(default_ctx_amount=30).create({})
        return super().sudo().with_context(default_ctx_amount=31).create({})

    def ctx_post(self):
        return super(XmlLspCtxOrder, self.with_context(default_ctx_amount=119)).ctx_post()

    def ctx_inner_lambda(self):
        return self.line_ids.mapped(lambda self: self.with_context(default_ctx_amount=215).create({}))

    def ctx_inner_method(self):
        def create(self, vals):
            return self.with_context(default_ctx_amount=193).create(vals)
        return create

    @staticmethod
    def ctx_static(self):
        return self.with_context(default_ctx_amount=189).create({})


class XmlLspCtxLine(models.Model):
    _name = 'xml_lsp.ctx.line'
    _description = 'Line'

    ctx_amount = fields.Integer()
    ctx_only_line = fields.Integer()
    order_id = fields.Many2one('xml_lsp.ctx.order')


class XmlLspCtxUses(models.Model):
    _name = 'xml_lsp.ctx.uses'
    _description = 'Uses'

    ctx_model = fields.Char()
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

    def receivers(self):
        orders = self.env['xml_lsp.ctx.order'].search([], limit=5)
        orders = orders.sudo()
        orders[0].with_context(default_ctx_amount=32).create({})
        for order in orders.sorted():
            order.with_context(default_ctx_amount=33).copy()
        return [order.with_context(default_ctx_amount=34).copy() for order in self.order_id]

    def positions(self):
        self.order_id[-1].with_context(default_ctx_amount=35).create({})
        self.order_id[:1].with_context(default_ctx_amount=36).create({})
        env = self.env(user=1)
        env['xml_lsp.ctx.order'].with_context(default_ctx_amount=37).create({})
        ctx = dict(self.env.context)
        ctx['default_ctx_amount'] = 38
        self.order_id.with_context(ctx).create({})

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

    def ternary_receivers(self, unknown, model):
        first = self.env['xml_lsp.ctx.order'] if not self.ctx_model else self.env[self.ctx_model]
        first.with_context(default_ctx_amount=160).create({})
        second = self.order_id if model else unknown.order_id
        second.with_context(default_ctx_amount=161).create({})
        ctx = {'default_ctx_amount': 162}
        second.with_context(ctx).create({})
        (self.order_id if model else unknown).sudo().with_context(default_ctx_amount=163).create({})
        (self.order_id if model else unknown)[0].with_context(default_ctx_amount=164).create({})
        third = (self.order_id or unknown).sudo()
        third.with_context(default_ctx_amount=165).create({})
        self.env[self.ctx_model].with_context(default_ctx_amount=166).create({})
        self._ternary(model).with_context(default_ctx_amount=167).create({})
        self._branches(model).with_context(default_ctx_amount=168).create({})

    def _ternary(self, model):
        return self.env['xml_lsp.ctx.order'] if model else self.env[self.ctx_model]

    def _branches(self, model):
        if model:
            return self.env['xml_lsp.ctx.order']
        return self.env[self.ctx_model]

    def rebound_receivers(self, unknown):
        order = self.order_id
        for record in unknown:
            order.with_context(default_ctx_amount=169).create({})
            order = record
        other = self.order_id

        def rebind():
            nonlocal other
            other = unknown
        rebind()
        other.with_context(default_ctx_amount=170).create({})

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

    def local_updated_with_pairs(self):
        ctx = {'default_ctx_amount': 171}
        ctx.update([('default_ctx_amount', 172)])
        self.order_id.with_context(ctx).create({})

    def local_updated_with_copy(self):
        ctx = {'default_ctx_amount': 173}
        ctx.update({'default_ctx_amount': 174}.copy())
        self.order_id.with_context(ctx).create({})

    def local_updated_by_method(self):
        ctx = dict(self.env.context, default_ctx_amount=175)
        ctx.update(self.plain({'default_ctx_amount': 176}))
        self.order_id.with_context(ctx).create({})

    def local_joined_key(self):
        ctx = {'default_ctx_amount': 177, 'default_' + 'ctx_amount': 1}
        self.order_id.with_context(ctx).create({})

    def local_comprehension(self):
        ctx = {'default_ctx_amount': 178}
        ctx = {**ctx, **{key: 1 for key in self.plain()}}
        self.order_id.with_context(ctx).create({})

    def local_merged(self):
        ctx = {'default_ctx_amount': 179}
        other = {'default_ctx_amount': 180}
        ctx.update(other)
        self.order_id.with_context(ctx).create({})

    def local_parameter(self, ctx):
        ctx['default_ctx_amount'] = 181
        ctx = dict(ctx, default_ctx_amount=182)
        self.order_id.with_context(ctx).create({})

    def local_read_first(self):
        ctx = dict(self.env.context)
        if ctx.get('default_ctx_amount', 183):
            ctx['default_ctx_amount'] = 184
        self.order_id.with_context(ctx).create({})

    def local_set_from_itself(self):
        ctx = dict(self.env.context)
        ctx['default_ctx_amount'] = ctx.get('default_ctx_amount', 185) or 186
        self.order_id.with_context(ctx).create({})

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

    def updated_action(self, action):
        action.update({'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 153}})
        action['res_model'] = 'xml_lsp.ctx.line'
        return dict({'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 154}}, res_model='xml_lsp.ctx.line')

    def action_of_another(self, action):
        return {'res_model': 'xml_lsp.ctx.order', 'context': {'default_ctx_amount': 152}, **action}

    def items_of_records(self, name):
        self.env['xml_lsp.ctx.line'].order_id['line_ids'].with_context(default_ctx_amount=190).create({})
        self.order_id[name].with_context(default_ctx_amount=191).create({})
        target = self.order_id[name]
        ctx = {'default_ctx_amount': 192}
        target.with_context(ctx).create({})

    def rebound_self(self, model):
        self.with_context(default_ctx_amount=194).create({})
        if model:
            self = self.env['xml_lsp.ctx.order']
        self.with_context(default_ctx_amount=195).create({})

    def rebound_by_statements(self, unknown):
        a = self.order_id
        b = self.order_id
        c = self.order_id
        match unknown:
            case [_, *b]:
                pass
            case {'key': _, **c}:
                pass
            case a:
                pass
        a.with_context(default_ctx_amount=196).create({})
        b.with_context(default_ctx_amount=197).create({})
        c.with_context(default_ctx_amount=198).create({})

    def rebound_by_pattern(self, unknown):
        order = self.order_id
        match unknown:
            case {'order': order}:
                pass
        order.with_context(default_ctx_amount=199).create({})

    def rebound_by_except(self):
        order = self.order_id
        try:
            self.plain()
        except ValueError as order:
            order.with_context(default_ctx_amount=200).create({})

    def rebound_by_import(self):
        json = self.order_id
        import json
        json.with_context(default_ctx_amount=201).create({})
        other = self.order_id
        from json import loads as other
        other.with_context(default_ctx_amount=202).create({})

    def rebound_by_definitions(self):
        order = self.order_id

        def order():
            pass
        order.with_context(default_ctx_amount=203).create({})
        other = self.order_id

        class other:
            pass
        other.with_context(default_ctx_amount=204).create({})

    def other_env(self):
        env = {'xml_lsp.ctx.order': self.order_id.line_ids}
        env['xml_lsp.ctx.order'].with_context(default_ctx_amount=205).create({})

    def local_merged_with_pairs(self):
        ctx = {'default_ctx_amount': 206}
        other = dict([('default_ctx_amount', 207)])
        ctx.update(other)
        self.order_id.with_context(ctx).create({})
        self.order_id.with_context(other, default_ctx_amount=208).create({})
        self.order_id.with_context(dict([('default_ctx_amount', 209)]), default_ctx_amount=210).create({})

    def local_given_twice(self):
        ctx = {'default_ctx_amount': 211}
        self.order_id.with_context(ctx).create({})
        ctx = dict(self.env.context)
        ctx.pop('default_ctx_amount', 212)
        self.order_id.with_context(ctx).create({})

    def local_added_to(self):
        ctx = dict(self.env.context, default_ctx_amount=213)
        ctx['default_ctx_amount'] += 214
        self.order_id.with_context(ctx).create({})

    def local_default(self, ctx={'default_ctx_amount': 216}):
        self.order_id.with_context(**ctx, default_ctx_amount=217).create({})
        self.order_id.with_context(ctx).create({})

    def local_two(self):
        ctx = {'default_ctx_amount': 218}
        other = {'default_ctx_amount': 219}
        self.order_id.with_context(**ctx, **other).create({})
