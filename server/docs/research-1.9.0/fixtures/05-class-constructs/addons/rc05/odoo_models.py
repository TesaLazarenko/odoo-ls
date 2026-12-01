from odoo import api, fields, models


class Mixin(models.AbstractModel):
    _name = 'rc05.mixin'
    _description = 'mixin'

    mixin_field = fields.Char()

    def mixin_method(self):
        return self


class Parent(models.Model):
    _name = 'rc05.parent'
    _description = 'parent'

    parent_field = fields.Char()

    def parent_method(self):
        return self


class Multi(models.Model):
    _name = 'rc05.multi'
    _inherit = ['rc05.mixin']
    _description = 'multi'


class Deleg(models.Model):
    _name = 'rc05.deleg'
    _inherit = ['rc05.mixin']
    _inherits = {'rc05.parent': 'parent_id'}
    _description = 'deleg'

    parent_id = fields.Many2one('rc05.parent', required=True, ondelete='cascade')
    rel = fields.Char(related='parent_field')                       # related through _inherits
    rel2 = fields.Char(related='parent_id.parent_field')
    total = fields.Char(compute='_compute_total')

    @api.depends('parent_field', 'mixin_field')                     # _inherits + mixin
    def _compute_total(self):
        for rec in self:
            rec.total = rec.parent_field + rec.mixin_field
            rec.parent_method()                                     # delegated method? (not in Python)
            rec.mixin_method(1)                                     # probe -> OLS01007 expected

    def check(self):
        self.search([('parent_field', '=', 'x')])                   # domain through _inherits
        self.search([('mixin_field', '=', 'x')])
        self.search([('create_date', '>', '2020-01-01')])           # magic field
        self.search([('display_name', 'ilike', 'x')])
        self.mapped('parent_field')
        self.create_uid.name
        self.write_date
        return self.read(['parent_field'])


class LoopFields(models.Model):
    _name = 'rc05.loop'
    _description = 'loop'

    for _i in range(3):                                             # fields in a class-body loop
        locals()['f_%d' % _i] = fields.Char()

    def check(self):
        self.search([('f_1', '=', 'x')])                            # f_1 exists at runtime


class Synth(models.Model):
    _name = 'rc05.synth'
    _description = 'synth'

    name = fields.Char()

    def check(self):
        return self.search([('name', '=', 'x')])


for _n in ('g_a', 'g_b'):                                           # added after the class body (like _add_field)
    setattr(Synth, _n, fields.Char())


class SynthCheck(models.Model):
    _inherit = 'rc05.synth'

    def check2(self):
        return self.search([('g_a', '=', 'x')])                     # field added by setattr after the class


class Both(models.Model):
    _name = 'rc05.both'
    _inherit = ['rc05.mixin', 'rc05.parent']
    _description = 'both'

    both_rel = fields.Char(related='parent_field')

    def check(self):
        self.search([('parent_field', '=', 1), ('mixin_field', '=', 2)])
        self.parent_method()
        self.mixin_method(1)                                        # probe -> OLS01007 expected
        return self.parent_method(1)                                # probe -> OLS01007 expected


class DelegCheck(models.Model):
    _inherit = 'rc05.deleg'

    def check3(self):
        return self.parent_method(1)    # _inherits gives fields only: AttributeError in Python


class BaseExt(models.AbstractModel):
    _inherit = 'base'

    def check4(self):
        self.search([('id', '=', 1), ('display_name', '=', 'x')])
        return self.search([('create_date', '>', '2020-01-01')])     # 'base' has no log access fields, the concrete models do
