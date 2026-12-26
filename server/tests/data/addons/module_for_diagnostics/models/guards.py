# The checks before an ORM call and the keys its overrides take, asserted by tests/diagnostics/guards.rs: the expected
# diagnostics are in the comment of their line.
from odoo import api, fields, models


class GuardsMixin(models.AbstractModel):
    _name = 'guards.mixin'
    _description = 'Guards Mixin'
    _order = 'guards_stamp'

    guards_stamp = fields.Char()
    guards_total = fields.Integer(compute='_compute_guards_total')

    @api.depends('guards_first_only', 'write')  # OLS03014
    def _compute_guards_total(self):
        self.guards_total = 0

    def on_self(self, other):
        self.create({'guards_label': 'x'})  # OLS03014
        if self._name == 'guards.first':
            self.create({'guards_label': 'x', 'guards_first_only': 'y'})
            self.create({'guards_tpyo': 1})  # OLS03014
            self.sudo().write({'guards_first_only': 'y'})
            self.with_context(a=1).write({'guards_tpyo': 1})  # OLS03014
            self.browse(1).write({'guards_first_only': 'y'})
            self[:1].write({'guards_first_only': 'y'})
            super().write({'guards_first_only': 'y'})
            self.search([('guards_first_only', '=', 'y')])
            self.search([('guards_second_only', '=', 'y')])
            self.search([('guards_tpyo', '=', 'y')])  # OLS03011
            self.env[self._name].write({'guards_first_only': 'y'})
            self.env['guards.second'].create({'guards_first_only': 1})  # OLS03014
            self.env['guards.second'].search([('guards_tpyo', '=', 1)])  # OLS03011
            for record in self:
                record.write({'guards_first_only': 'y'})
                record.write({'guards_tpyo': 1})  # OLS03014
            records = self.sudo()
            records.write({'guards_first_only': 'y'})
            [rec.write({'guards_first_only': 'y'}) for rec in self]
            [rec.write({'guards_tpyo': 'y'}) for rec in self]  # OLS03014
            self.write({'guards_first_key': 1})
        elif self._name in ('guards.first', 'guards.second'):
            self.write({'guards_second_only': 'y'})
            self.write({'guards_first_only': 'y'})  # OLS03014
        elif self._name in ('guards.first', other._name):
            self.write({'guards_first_only': 'y'})  # OLS03014
        elif self._name == 'guards.known_nowhere':
            self.write({'guards_any': 'y'})
        if other._name == 'guards.first':
            self.write({'guards_first_only': 'y'})  # OLS03014

    def after_return(self, other):
        if self._name != 'guards.first':
            return self.write({'guards_first_only': 'y'})  # OLS03014
        self.write({'guards_first_only': 'y'})
        self.write({'guards_tpyo': 'y'})  # OLS03014

    def after_else(self):
        if 'guards.first' == self._name:
            pass
        else:
            return
        self.write({'guards_first_only': 'y'})

    def in_operands(self):
        self._name == 'guards.first' and self.write({'guards_first_only': 'y'})
        self._name != 'guards.first' or self.write({'guards_first_only': 'y'})
        self._name != 'guards.first' and self.write({'guards_first_only': 'y'})  # OLS03014
        self.write({'guards_first_only': 'y'}) if self._name == 'guards.first' else None
        (self._name == 'guards.first' or self._name == 'guards.second') and self.write({'guards_second_only': 'y'})
        (self._name == 'guards.first' or self.guards_stamp) and self.write({'guards_first_only': 'y'})  # OLS03014
        not (self._name != 'guards.first') and self.write({'guards_first_only': 'y'})


class GuardsFirst(models.Model):
    _name = 'guards.first'
    _inherit = ['guards.mixin']
    _description = 'Guards First'

    guards_label = fields.Char()
    guards_first_only = fields.Char()
    guards_second_id = fields.Many2one('guards.second')
    guards_computed = fields.Char(compute='_compute_guards_computed')

    def write(self, vals):
        vals.pop('guards_first_key', None)
        return super().write(vals)

    @api.depends('guards_label')
    def _compute_guards_computed(self):
        second = self.env['guards.second'].new({})
        second.guards_stamp = 'z'
        for record in self:
            record.guards_computed = 'a'
            record.guards_stamp = 'b'  # OLS03019

    def other_receiver(self, partner, flag):
        if self._name == 'guards.first':
            self.env['guards.second'].create({'guards_first_only': 1})  # OLS03014
            self.write({'guards_tpyo': 1})  # OLS03014
        if partner._name != 'res.partner':
            return
        self.write({'guards_tpyo': 2})  # OLS03014
        self.search([('guards_tpyo', '=', 2)])  # OLS03011
        records = self.env['guards.first'] if flag else self.env['guards.second']
        if records._name == 'guards.second':
            records.write({'guards_second_only': 1})
            records.write({'guards_tpyo': 3})  # OLS03014
            records = self.env['guards.first']
            records.write({'guards_second_only': 2})  # OLS03014
        if records.guards_second_id._name == 'guards.second':
            records.guards_second_id.write({'guards_tpyo': 4})  # OLS03014


class GuardsSecond(models.Model):
    _name = 'guards.second'
    _inherit = ['guards.mixin']
    _description = 'Guards Second'

    guards_label = fields.Char()
    guards_second_only = fields.Char()

    def guards_call(self):
        pass


class GuardsCallFirst(models.Model):
    _name = 'guards.call'
    _description = 'Guards Call'

    def guards_call(self, value):
        pass

    def alternatives(self, flag):
        first = self.env['guards.call'] if flag else self.env['guards.second']
        first.guards_call(1)  # OLS01009
        second = self.env['guards.second'] if flag else self.env['guards.call']
        second.guards_call(1)  # OLS01009
        second.guards_call()  # OLS01009


class GuardsKeys(models.Model):
    _name = 'guards.keys'
    _description = 'Guards Keys'
    _rec_names_search = ['guards_not_used']

    GUARDS_HELPER_KEYS = ['guards_listed']
    GUARDS_COPY_KEYS = ['guards_copy_listed']
    GUARDS_NEW_KEYS = ['guards_new_listed']

    name = fields.Char()

    @api.model_create_multi
    def create(self, vals_list):
        for index, vals in enumerate(vals_list):
            vals.pop('guards_taken', None)
            if 'guards_tested' in vals:
                vals = dict(vals)
                del vals['guards_tested']
            vals['guards_stored'] = index
            extra = {'guards_other_dict': 1}
            extra.pop('guards_other_dict')
        items = [vals.get('guards_item') for vals in vals_list]
        first = vals_list[0]['guards_first_item']
        copies = [{**vals} for vals in vals_list]
        for copy, flag in zip(copies, [True]):
            copy.pop('guards_copied')
        if self.env.context.get('guards_context'):
            return items, first
        return super().create(vals_list)

    def write(self, vals):
        vals = self._guards_filter(vals, self.GUARDS_HELPER_KEYS)  # OLS03034
        return super().write(vals)

    def copy_data(self, default=None):
        default = dict(default or {})
        default.pop('guards_copy_data', None)
        default = self._guards_filter(default, self.GUARDS_COPY_KEYS)  # OLS03034
        return super().copy_data(default)

    def new(self, values=None, origin=None, ref=None):
        values = dict(values or {})
        values.pop('guards_new', None)
        values = self._guards_filter(values, self.GUARDS_NEW_KEYS)  # OLS03034
        return super().new(values, origin, ref)

    def use_copies(self):
        self.copy({'guards_copy_data': 1, 'guards_taken': 1})
        self.copy_data({'guards_copy_data': 1, 'guards_taken': 1})
        self.new({'guards_new': 1})
        self.copy({'guards_new': 1})  # OLS03014
        self.new({'guards_copy_data': 1})  # OLS03014

    def use_lists(self):
        # a list is for the methods that use it, one of `create` or `write` for both
        self.copy({'guards_copy_listed': 1, 'guards_listed': 1})
        self.copy_data({'guards_copy_listed': 1})
        self.new({'guards_new_listed': 1})
        self.write({'guards_copy_listed': 1})  # OLS03014
        self.create({'guards_copy_listed': 1})  # OLS03014
        self.new({'guards_copy_listed': 1})  # OLS03014
        self.new({'guards_listed': 1})  # OLS03014
        self.write({'guards_new_listed': 1})  # OLS03014
        self.copy({'guards_new_listed': 1})  # OLS03014

    def use_keys(self):
        self.create({'guards_taken': 1, 'guards_tested': 1, 'guards_item': 1, 'guards_first_item': 1})
        self.create({'guards_copied': 1})
        self.create({'guards_listed': 1})
        self.write({'guards_listed': 1})
        self.create({'guards_stored': 1})  # OLS03014
        self.create({'guards_other_dict': 1})  # OLS03014
        self.create({'guards_context': 1})  # OLS03014
        self.create({'guards_not_used': 1})  # OLS03014
        self.write({'guards_taken': 1})  # OLS03014
        self.update({'guards_listed': 1})  # OLS03014
        self.create({'record': 1})  # OLS03014
        self.create({'stored': 1})  # OLS03014
        self.env['guards.second'].create({'inherited': 1})  # OLS03014


class GuardsOutsideDependencies(models.Model):
    _name = 'guards.outside_user'
    _description = 'Guards Outside User'

    def checked_override(self):
        # the model and the override that takes the key are of a module outside the dependencies
        if self._name == 'guards.outside':
            self.write({'guards_outside_key': 1})
            self.write({'guards_tpyo': 1})  # OLS03014
            self.create({'guards_outside_key': 1})  # OLS03014
        self.write({'guards_outside_key': 1})  # OLS03014


class GuardsAbstract(models.AbstractModel):
    _name = 'guards.abstract'
    _description = 'Guards Abstract'

    def fields_of_some_model(self):
        self.search([('guards_first_only', '=', 1)])
        self.search([('use_keys', '=', 1)])  # OLS03011
        self.search([('_rec_names_search', '=', 1)])  # OLS03011
        self.search([('guards_no_model', '=', 1)])  # OLS03011


class GuardsPlain:
    def declare(self, name):
        class GuardsNotAModel:
            _name = f'guards_plain.{name}'

        return GuardsNotAModel


class GuardsNoModel(GuardsPlain):
    _name = f"guards_plain2.{__name__}"


class GuardsPlainUser(models.Model):
    _name = 'guards.plain'
    _description = 'Guards Plain'

    def use(self):
        self.env['guards_plain.x']  # OLS03002
        self.env['guards_plain2.x']  # OLS03002

    def model_by_name(self, known):
        plain = 'guards_plain3.x'
        self.env[plain]  # OLS03002
        model = None
        if 'guards_plain3.x' in self.env:
            model = 'guards_plain3.x'
        if model:
            self.env[model].search([])
        if model is not None:
            self.env[model].search([])
        if not model:
            return
        name = model
        self.env[name].search([])
        if known:
            other = 'guards.second'
        else:
            other = False
        if other:
            self.env[other].create({'missing_by_name': 1})  # OLS03014
