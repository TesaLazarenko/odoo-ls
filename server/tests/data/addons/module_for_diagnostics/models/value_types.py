# Values stored in fields, asserted by tests/diagnostics/ols03031.rs: one case per statement, found by its
# line, which must stay unique and ASCII-only.
from datetime import date, datetime
from typing import Any

from odoo import api, fields, models
from odoo.addons.module_that_is_not_there import make_field


def make_nothing_known():
    return name_that_is_not_defined()


def make_anything() -> Any:
    return name_that_is_not_defined()


def make_object() -> object:
    return name_that_is_not_defined()


def make_counter() -> fields.Integer:
    return name_that_is_not_defined()


def compute_nothing(records):
    pass


class UnstoredCounter(fields.Integer):
    store = False


class CheckedCode(fields.Integer):
    def convert_to_cache(self, value, record, validate=True):
        return super().convert_to_cache(value, record, validate)


class PlainCounter(fields.Integer):
    pass


class ValueTypesMixin(models.AbstractModel):
    _name = 'value_types.mixin'
    _description = 'Value Types Mixin'

    def link(self, record):
        record.other_id = self


class ValueTypesOther(models.Model):
    _name = 'value_types.other'
    _description = 'Value Types Other'

    other_name = fields.Char()
    other_count = fields.Integer()


class ValueTypesRecord(models.Model):
    _name = 'value_types.record'
    _description = 'Value Types Record'

    sequence = fields.Integer()
    amount = fields.Float()
    price = fields.Monetary()
    name = fields.Char()
    active = fields.Boolean()
    day = fields.Date()
    moment = fields.Datetime()
    parent_id = fields.Many2one('value_types.record')
    other_id = fields.Many2one('value_types.other')
    mixed_id = fields.Many2one('value_types.mixin')
    line_ids = fields.One2many('value_types.record', 'parent_id')
    tag_ids = fields.Many2many('value_types.other')
    code = CheckedCode()
    counter = PlainCounter()
    total = fields.Integer(compute='_compute_total', inverse='_inverse_total')

    unstored = fields.Integer(store=False)
    only_inverse = fields.Integer(inverse='_inverse_total')
    lambda_computed = fields.Integer(compute=lambda self: None)
    function_computed = fields.Integer(compute=compute_nothing)
    stored_computed = fields.Integer(compute='_compute_total', store=True)
    maybe_stored = fields.Integer(store=name_that_is_not_defined)
    any_arguments = fields.Integer(**name_that_is_not_defined)
    per_company = fields.Integer(company_dependent=True)
    per_company_stored = fields.Integer(company_dependent=True, store=True)
    serialized = fields.Integer(sparse='data')
    own_class = UnstoredCounter()
    from_factory = make_counter()

    def _compute_total(self):
        self.total = 0

    def _inverse_total(self):
        pass

    def assignments(self, text: str, number: int, unknown, items: list, flag: bool):
        records = self.search([])
        records.sequence = "dfgh"
        self.sequence = "12"
        self.sequence = text
        self.sequence = unknown
        self.sequence = {'id': 1}
        self.sequence = [1]
        self.sequence = []
        self.sequence = date.today()
        self.sequence = self
        self.sequence = "a" if flag else 1
        self.amount = "1.5"
        self.amount = "much"
        self.price = self
        self.name = 5
        self.active = "yes"
        self.day = "2024-01-31"
        self.day = "31/01/2024"
        self.day = False
        self.day = 5
        self.day = datetime.now()
        self.moment = "2024-01-31T10:00:00"
        self.moment = date.today()
        self.parent_id = self.id
        self.parent_id = "x"
        self.parent_id = text
        self.parent_id = ""
        self.parent_id = items
        self.parent_id = flag
        self.parent_id = True
        self.parent_id = self.env['value_types.other']
        self.parent_id = self.env['value_types.record']
        self.parent_id = text if flag else self.name
        self.mixed_id = self.env['value_types.other']
        self.line_ids = 5
        self.line_ids = number
        self.line_ids = ""
        self.line_ids = False
        self.line_ids = [(5, 0, 0)]
        self.line_ids = self
        self.tag_ids = self
        self.code = "checked"
        self.counter = "plain"
        self.not_a_field = "x"
        self.env['value_types.other'].other_name = 5
        self.sequence, self.name = "pair", "x"
        empty = ""
        self.parent_id = empty
        unknown.sequence = "x"
        self.day = "2024-01- 5"
        self.day = "2024- 1-31"
        self.moment = "2024-01- 5 10:00:59"
        self.moment = "2024-01-31 10:00:60"
        self.sequence = "\u0661\u0662"
        self.amount = "\u0661\u0662"
        self.day = "\uff12\uff10\uff12\uff14-01-05"
        self.moment = "2024-01-05 1\u0665:00:00"
        with self.assertRaises(ValueError):
            self.parent_id = "raised"

    def values(self, other, flag):
        self.write({'sequence': "written"})
        self.create([{'sequence': 'created'}])
        self.create({'name': 'x', 'day': 'today'})
        self.copy({'amount': 'copied'})
        self.update({'parent_id': 'updated'})
        self.new({'line_ids': False})
        self.new({'line_ids': ""})
        self.write({'line_ids': ""})
        self.new({'parent_id': self.env['value_types.other']})
        self.new({'tag_ids': self})
        self.new({'price': self})
        self.write({'parent_id': self.env['value_types.other']})
        self.create({'sequence': {'id': 1}})
        self.create({'sequence': {}})
        self.copy({'sequence': {'id': 2}})
        self.copy_data({'sequence': {'id': 3}})
        self.write({'sequence': {'id': 4}})
        self.new({'sequence': {'id': 5}})
        self.create({'total': {'id': 6}})
        self.create({'total': 'computed'})
        self.create({'unstored': {'id': 9}})
        self.create({'only_inverse': {'id': 10}})
        self.create({'lambda_computed': {'id': 11}})
        self.create({'function_computed': {'id': 12}})
        self.create({'stored_computed': {'id': 13}})
        self.create({'maybe_stored': {'id': 14}})
        self.create({'any_arguments': {'id': 15}})
        self.create({'per_company': {'id': 16}})
        self.create({'per_company_stored': {'id': 17}})
        self.create({'serialized': {'id': 18}})
        self.create({'own_class': {'id': 19}})
        self.create({'from_factory': {'id': 20}})
        self.create({'unstored': 'not stored'})
        self.new({'tag_ids': 0})
        self.new({'tag_ids': {}})
        self.new({'tag_ids': []})
        self.new({'tag_ids': None})
        self.env['value_types.other'].write({'other_name': 'x'})
        self.write({'parent_id': other.id, 'sequence': other})
        self.write(vals={'moment': 'by keyword'})
        with self.assertRaises(ValueError):
            self.write({'parent_id': True})


class ValueTypesOverride(models.Model):
    _inherit = 'value_types.record'

    def write(self, vals):
        vals["sequence"] = "sdf"
        vals["name"] = "sdf"
        vals["unknown_key"] = "sdf"
        vals["sequence"] = {'id': 8}
        vals.update({'amount': 'merged'})
        vals.update(day='keyword')
        vals.setdefault('moment', 'default')
        first = vals.setdefault('sequence', 'assigned')
        second: object = vals.setdefault('sequence', 'annotated assignment')
        vals['sequence'], vals['name'] = ['from a list', 'x']
        [vals['amount'], vals['name']] = 'into a list', 'x'
        vals['sequence'], *others = 'before a star', 1
        if first or second or others:
            return vals.update(sequence='returned')
        return super().write(vals)

    @api.model_create_multi
    def create(self, vals_list):
        for vals in vals_list:
            vals['parent_id'] = 'looped'
        vals_list[0]['sequence'] = 'first'
        vals_list[0]['sequence'] = {'id': 7}
        return super().create(vals_list)

    def copy(self, default=None):
        default = dict(default or {})
        default['sequence'] = 'duplicated'
        return super().copy(default)


class ValueTypesAnnotated(models.Model):
    _inherit = 'value_types.other'

    def write(self, vals: "ValuesType"):
        vals["other_count"] = "annotated"
        return super().write(vals)

    def copy(self, default: dict = None):
        default["other_count"] = "own dict"
        return super().copy(default)


class ValueTypesRebound(models.Model):
    _inherit = 'value_types.record'

    def write(self, vals):
        vals = self._prepared(vals)
        vals["sequence"] = "rebound"
        return super().write(vals)

    def _prepared(self, vals):
        vals["sequence"] = "other method"
        return vals


class ValueTypesRelisted(models.Model):
    _inherit = 'value_types.other'

    @api.model_create_multi
    def create(self, vals_list: "list[ValuesType]"):
        vals_list = self._relisted(vals_list)
        for vals in vals_list:
            vals['other_count'] = 'relisted'
        return super().create(vals_list)

    def _relisted(self, values_list):
        return values_list


class ValueTypesRedefinable(models.Model):
    _name = 'value_types.redefinable'
    _description = 'Value Types Redefinable'

    by_import = fields.Integer()
    by_call = fields.Integer()
    by_any = fields.Integer()
    by_object = fields.Integer()
    under_method = fields.Integer()
    under_constant = fields.Integer()
    under_none = fields.Integer()
    under_class = fields.Integer()


class ValueTypesRedefined(models.Model):
    _inherit = 'value_types.redefinable'

    by_import = make_field()
    by_call = make_nothing_known()
    by_any = make_anything()
    by_object = make_object()
    under_constant = 5
    under_none = None
    under_class = int

    def under_method(self):
        return 0

    def redefinitions(self):
        self.by_import = "redefined by an import"
        self.by_call = "redefined by a call"
        self.by_any = "redefined by anything"
        self.by_object = "redefined by an object"
        self.under_method = "under a method"
        self.under_constant = "under a constant"
        self.under_none = "under none"
        self.under_class = "under a class"
        self.write({'by_import': 'written over an import'})


class ValueTypesDelegating(models.Model):
    _name = 'value_types.delegating'
    _description = 'Value Types Delegating'
    _inherits = {'value_types.redefinable': 'redefinable_id'}

    redefinable_id = fields.Many2one('value_types.redefinable', required=True, ondelete='cascade')

    def redefinitions(self):
        self.by_import = "delegated to an import"
        self.under_constant = "delegated under a constant"


class ValueTypesPlain:
    def write(self, vals):
        vals["sequence"] = "plain class"


class ValueTypesReferences(models.Model):
    _inherit = 'value_types.record'

    ref_value = fields.Reference(selection=[('value_types.other', 'Other')])

    def reference_assignments(self):
        self.parent_id = self.ref_value
        self.create({'parent_id': self.ref_value})
        literal_items = ['a']
        self.create({'parent_id': literal_items[0]})


class ValueTypesCreatedByModel(models.Model):
    _name = 'value_types.created_by_model'
    _description = 'Value Types Created By Model'

    count = fields.Integer()

    @api.model
    def create(self, vals):
        vals["count"] = "abc"
        vals[0]['count'] = 'x'
        for one in vals:
            one['count'] = 'y'
        return super().create(vals)


class ValueTypesCreatedSingle(models.Model):
    _name = 'value_types.created_single'
    _description = 'Value Types Created Single'

    count = fields.Integer()

    @api.model_create_single
    def create(self, vals):
        vals["count"] = "single"
        vals[0]['count'] = 'single item'
        for item in vals:
            item['count'] = 'single loop'
        return super().create(vals)
