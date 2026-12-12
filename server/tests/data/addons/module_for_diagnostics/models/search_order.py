# `order` of the search methods and key of `sorted`, asserted by tests/diagnostics/ols03029.rs: one case per call, found by
# its line, which must stay unique and ASCII-only.
from odoo import fields, models


class SearchOrderKwargs(models.Model):
    _name = 'search_order.kwargs'
    _description = 'Search Order Kwargs'

    name = fields.Char()

    def _search(self, domain, *args, **kwargs):
        # An override that does not declare `order`: it goes to `**kwargs`, or to `*args` by position
        return super()._search(domain, *args, **kwargs)

    def kwargs_orders(self):
        self._search([], order='name desc')
        self._search([], order='name dsc')
        self._search([], order='unknown_kwargs_field')
        self._search([], 0, None, 'unknown_args_field')


class SearchOrderRecord(models.Model):
    _name = 'search_order.record'
    _description = 'Search Order Record'

    name = fields.Char()
    parent_id = fields.Many2one('search_order.record')
    child_ids = fields.One2many('search_order.record', 'parent_id')
    concrete_sorted_field = fields.Char()
    sort_day = fields.Date()
    sort_moment = fields.Datetime()

    def search_orders(self):
        self.search([], order='name desc, parent_id.id')
        self.search([], order='name dsc')
        self.search([], order='unknown_search_field')
        self.search([], 0, None, 'parent_id.name')
        self.search_fetch([], ['name'], order='name nulls')
        self.search_read([], order='name,,id')
        self.search([], order='')
        self.search([], order=self._order)
        # The fields of the model searched, not of the class the call is in
        self.env['search_order.kwargs'].search([], order='parent_id')
        # A field and at most one property of it
        self.search([], order='name.lang.code desc')
        self.search([], order='parent_id.parent_id.name')
        # The key of `sorted`: one field before 19.0, an order from 19.0
        self.sorted('name')
        self.sorted('parent_id.name')
        self.sorted(key='parent_id.parent_id.name desc')
        self.sorted(key=lambda record: record.name)
        self.sorted('')
        self.sorted('name desc')
        self.sorted('name, id')
        self.sorted(' name')
        self.sorted('unknown_sorted_field')
        self.sorted('Name')
        self.sorted('name dsc')
        self.sorted('name nulls  first')
        self.sorted('name,')
        self.sorted('name:month')
        self.sorted('"name"')
        self.sorted('child_ids')
        self.sorted('parent_id.id desc')
        self.sorted('parent_id')
        self.sorted('x_manual_sorted')
        self.sorted('id')
        self.env['search_order.kwargs'].sorted('parent_id')
        self.sorted('parent_id.')
        self.sorted('.id')
        self.sorted('name:')
        self.sorted('name:m1')
        self.sorted('child_ids.id')
        self.sorted('parent_id.ID')
        self.sorted('name, unknown_sorted_field2')
        self.sorted('name, child_ids')
        self.sorted('name.id')
        self.sorted('sort_day.month_number')
        self.sorted('sort_day.hour_number')
        self.sorted('sort_moment.hour_number desc')
        self.sorted('sort_moment.month')
        self.sorted('display_name.no_error')
        self.sorted('parent_id:month')
        # Not a search method
        return self.with_context(order='unknown_context_field')

    def sorted_on_unknown_model(self, model_name):
        # The model is not known: only the syntax of the key is checked
        return self.env[model_name].sorted('anything desc')

    def sorted_on_base_records(self, records: models.BaseModel):
        # Records of any model: only the syntax of the key is checked
        return records.sorted('any_field desc')


class SearchOrderMixin(models.AbstractModel):
    _name = 'search_order.mixin'
    _description = 'Search Order Mixin'

    def mixin_sorts(self):
        # The records are of a concrete model, which may have the field
        return self.sorted('concrete_sorted_field')

    def mixin_unknown_sorts(self):
        # No model has this field
        return self.sorted('unknown_mixin_sorted_field')


class SearchOrderPlainClass:
    # Not a model: its `search` is only named like a search method
    def search(self, query, order=None):
        return query

    def plain_orders(self):
        self.search('x', order='unknown_plain_field desc')


class SearchOrderDeclared(models.Model):
    _name = 'search_order.declared'
    _description = 'Search Order Declared'

    name = fields.Char()

    def search_read(self, domain=None, fields=None, offset=0, limit=None, order=None, **read_kwargs):
        # An override that declares `order` too, as many in Odoo do
        return super().search_read(domain, fields, offset, limit, order, **read_kwargs)

    def declared_orders(self):
        self.search_read([], order='unknown_declared_field')
        self.search_read([], None, 0, None, 'name dsc')
