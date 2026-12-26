# The item of a call that returns several types, asserted by tests/diagnostics/subscript_alternatives.rs: one case per
# line, which must stay unique and ASCII-only.
from typing import Any, TypedDict

from odoo import fields, models

Records = list[object]


class SubscriptAlternativesOwn(models.Model):
    _name = 'subscript_alternatives.own'
    _description = 'Subscript Alternatives Own'

    def write(self, vals):
        return super().write(vals)


class OwnValues(TypedDict, total=False):
    own: SubscriptAlternativesOwn


class SubscriptAlternatives(models.Model):
    _name = 'subscript_alternatives.record'
    _description = 'Subscript Alternatives'

    name = fields.Char()
    day = fields.Date()
    link_id = fields.Many2one('res.users')

    def record_or_user(self, flag):
        if flag:
            return (self.env['subscript_alternatives.record'], 1)
        return (self.env['res.users'], 'x')

    def unknown_or_int(self, flag, thing):
        if flag:
            return (thing, 1)
        return (1, 'x')

    # both models override `create`, `write` and `copy`
    def user_or_partner(self, flag):
        if flag:
            return self.env['res.users'], 1
        return self.env['res.partner'], 'x'

    def partner_or_user(self, flag):
        if flag:
            return self.env['res.partner'], 'x'
        return self.env['res.users'], 1

    def user_or_partner_or_unknown(self, flag, thing):
        if flag:
            return self.env['res.users'], 1
        if thing:
            return thing, 2
        return self.env['res.partner'], 'x'

    def record_or_other(self, flag):
        if flag:
            return self.env['subscript_alternatives.record'], 1
        return self.env['subscript_alternatives.other'], 'x'

    def none_or_users(self, flag):
        if not flag:
            return None, None
        return self.env['res.users'].search([]), 1

    def false_or_users(self, flag):
        if not flag:
            return False, 0
        return self.env['res.users'].search([]), 1

    def none_or_unknown(self, flag, thing):
        if not flag:
            return None, None
        return thing.compute(), 1

    def unknown_or_partner(self, flag, thing):
        if flag:
            return thing, 1
        return self.env['res.partner'], 'x'

    # known by its default only: the caller may give records of another model
    def users_by_default(self, users=None):
        if not users:
            users = self.none_or_users(1)[0]
        return users

    def user_or_partner_returned(self, flag):
        return self.user_or_partner(flag)[0]

    def page_values(self):
        return {'user': self.env['res.users'], 'page': 'home'}

    def pages_values(self):
        return {'user': self.env['res.users'], 'partner': self.env['res.partner'], 'page': 'home'}

    def text_or_users(self, flag):
        if flag:
            return 'none', 0
        return self.env['res.users'].search([]), 1

    def users_or_nothing(self, flag):
        if flag:
            return {'rec': self.env['res.users']}
        return {}

    def list_of_one_model(self, flag):
        if flag:
            return [self.env['res.users']]
        return [self.env['res.partner']]

    def subscript_alternatives(self, flag, thing):
        # the value may be of the model that has the field
        self.record_or_user(flag)[0].search([('login', '=', 1)])
        self.record_or_user(flag)[0].write({'login': 'x'})
        value = self.record_or_user(flag)
        value[0].search([('login', '!=', 1)])
        # one of the types may be stored, or is not known
        self.write({'day': self.record_or_user(flag)[1]})
        self.write({'day': self.unknown_or_int(flag, thing)[0]})
        # the index is evaluated once
        self.record_or_user(flag)[self.env['unknown.model'].id]
        (self.env if flag else self.with_user(1).env)['unknown.model.of.two']

    def several_models(self, flag, thing):
        self.user_or_partner(flag)[0].write({'login': 'a1'})
        self.user_or_partner(flag)[0].create({'login': 'a2'})
        self.user_or_partner(flag)[0].copy({'login': 'a3'})
        self.partner_or_user(flag)[0].write({'login': 'b1'})
        self.partner_or_user(flag)[0].create({'login': 'b2'})
        self.partner_or_user(flag)[0].search([('login', '=', 'b3')])
        self.partner_or_user(flag)[0].sudo().search([('login', '=', 'b4')])
        self.user_or_partner(flag)[0].sudo().write({'login': 'c1'})
        self.user_or_partner(flag)[0].sudo().search([('login', '=', 'c2')])
        self.user_or_partner(flag)[0].sudo().search([], order='login')
        self.user_or_partner(flag)[0].with_context(a=1).search([('login', '=', 'c3')])
        self.user_or_partner(flag)[0].exists().write({'login': 'c4'})
        self.user_or_partner(flag)[0].sudo()[0].write({'login': 'c5'})
        self.user_or_partner(flag)[0].search([], limit=1).write({'login': 'c6'})
        self.user_or_partner(flag)[0].filtered(lambda r: r.write({'login': 'c7'}))
        self.user_or_partner_returned(flag).write({'login': 'c8'})
        self.user_or_partner_or_unknown(flag, thing)[0].write({'login': 'c9'})
        (self.env['res.users'] if flag else self.env['res.partner'])[0].write({'login': 'd1'})
        (self.env['res.users'] if flag else self.env['res.partner'])[:1].write({'login': 'd2'})
        records, number = self.user_or_partner(flag)
        records.write({'login': 'e1'})
        records.sudo().search([('login', '=', 'e2')])
        for one in self.user_or_partner(flag)[0]:
            one.write({'login': 'e3'})
            one.write({'nowhere_1': 1})
        for index, numbered in enumerate(self.user_or_partner(flag)[0]):
            numbered.write({'login': 'e4'})
        # the fields of the two models lead to different ones
        self.record_or_other(flag)[0].link_id.write({'login': 'f1'})
        self.record_or_other(flag)[0].link_id.sudo().search([('login', '=', 'f2')])
        self.record_or_other(flag)[0].mapped('link_id').write({'login': 'f3'})
        link = self.record_or_other(flag)[0].link_id
        link.write({'login': 'f4'})
        self.record_or_other(flag)[0].link_id.write({'nowhere_2': 1})
        # no model has it
        self.user_or_partner(flag)[0].write({'nowhere_3': 1})
        self.partner_or_user(flag)[0].create({'nowhere_4': 1})
        self.user_or_partner(flag)[0].search([('nowhere_5', '=', 1)])
        self.user_or_partner(flag)[0].sudo().search([('nowhere_6', '=', 1)])
        self.user_or_partner(flag)[0].search([], order='nowhere_7')
        records.search([('nowhere_8', '=', 1)])
        (self.env['res.users'] if flag else ())[0].write({'nowhere_9': 1})

    def one_model(self, flag, thing):
        users, number = self.none_or_users(flag)
        for user in users:
            user.search([('nowhere_10', '=', 1)])
        for other_user in self.none_or_users(flag)[0]:
            other_user.search([('nowhere_11', '=', 1)])
        some_users, number = self.false_or_users(flag)
        some_users.search([('nowhere_12', '=', 1)])
        self.none_or_users(flag)[0].partner_id.search([('nowhere_13', '=', 1)])
        self.text_or_users(flag)[0].search([('nowhere_14', '=', 1)])
        self.text_or_users(flag)[0].partner_id.search([('nowhere_15', '=', 1)])
        # the values of a dict of several types: another module may add one of another type
        page = self.page_values()
        page['methods'].update({'post': 'h1'})
        pages = self.pages_values()
        pages['methods'].update({'post': 'h2'})
        for any_user in self.users_by_default(self.env['res.partner']):
            any_user.write({'is_company': True})
        first, number = self.none_or_unknown(flag, thing)
        (first or self.env['res.partner']).write({'login': 'g1'})
        (first or self.env['res.partner']).search([('login', '=', 'g2')])
        self.write({'day': first or 5})
        self.unknown_or_partner(flag, thing)[0].write({'login': 'g3'})
        page['user'].partner_id.search([('nowhere_16', '=', 1)])

    # the values of a literal: its records are of the models that it holds at first
    def records_of_a_literal(self, flag, thing):
        users = self.env['res.users']
        partner = self.env['res.partner']
        [self.env['res.users']][0].write({'nowhere_20': 1})
        {'user': self.env['res.users']}['user'].write({'nowhere_21': 1})
        {'user': self.env['res.users']}['user'].create({'nowhere_22': 1})
        data = {'user': users, 'other': users}
        data['user'].write({'nowhere_23': 1})
        listed = [users]
        listed[0].write({'nowhere_24': 1})
        listed[-1:][0].write({'nowhere_25': 1})
        listed.pop().write({'nowhere_26': 1})
        for user in listed:
            user.write({'nowhere_27': 1})
        self.users_or_nothing(flag)['rec'].write({'nowhere_28': 1})
        page = {'user': users, 'page': 'home'}
        page['user'].write({'nowhere_29': 1})
        page['user'].partner_id.write({'nowhere_30': 1})
        # of two models: when none has it
        both = {'user': users, 'partner': partner}
        both['partner'].write({'nowhere_31': 1})
        both['partner'].write({'login': 'h1'})
        both['partner'].sudo().write({'login': 'h2'})
        both['partner'].company_id.write({'nowhere_32': 1})
        [users, partner][0].write({'nowhere_33': 1})
        [users, partner][0].write({'login': 'h3'})
        [users, partner][0].company_id.search([('nowhere_34', '=', 1)])
        self.list_of_one_model(flag)[0].write({'nowhere_35': 1})
        self.list_of_one_model(flag)[0].write({'login': 'h4'})
        # of a type that is not known
        {'user': self.unknown_or_partner(flag, thing)[0]}['user'].write({'login': 'h5'})
        unsure = [self.unknown_or_partner(flag, thing)[0]]
        unsure[0].write({'login': 'h6'})
        (unsure[0] or partner).write({'login': 'h7'})
        (partner or unsure[0]).write({'login': 'h8'})
        # a method that is not overridden may be called on another value
        both['partner'].search([('login', '=', 'h9')])
        both['partner'].update({'login': 'h10'})
        # what the methods of the records give is not in the literal
        [users, partner][0].sudo().search([('nowhere_36', '=', 1)])
        # nothing changes a literal whose item is read where it is written
        {'user': users, 'page': 'home'}['user'].search([('nowhere_37', '=', 1)])
        data['user'].search([('nowhere_38', '=', 1)])
        (users or partner).write({'nowhere_39': 1})

    # a declared type that says nothing of the items, or is wider: records of any model may be there. `res.users` overrides
    # `write`, the model of `self.env['subscript_alternatives.other']` does not
    def records_of_a_declared_literal(self):
        users = self.env['res.users']
        other = self.env['subscript_alternatives.other']
        user_values: dict[str, Any] = {'a': users}
        user_values['b'] = self
        user_values['b'].write({'day': 'i1'})
        user_values.get('b').write({'day': 'i2'})
        user_values.get('b').sudo().write({'day': 'i3'})
        user_values.get('b').browse(1).write({'day': 'i4'})
        other_values: dict[str, Any] = {'a': other}
        other_values.get('b').write({'day': 'i5'})
        other_values['b'].sudo().write({'day': 'i6'})
        other_values.pop('b').search([('day', '=', 'i7')])
        other_values.get('b').link_id.write({'login': 'i8'})
        user_lists: dict[str, list] = {'a': [users]}
        for user in user_lists['a']:
            user.write({'day': 'j1'})
            user.sudo().write({'day': 'j2'})
        other_lists: dict[str, list] = {'a': [other]}
        other_lists['a'][1].write({'day': 'j3'})
        for one in other_lists['a']:
            one.write({'day': 'j4'})
            one.sudo().write({'day': 'j5'})
        user_records: list[models.BaseModel] = [users]
        user_records[1].write({'day': 'k1'})
        user_records.pop().write({'day': 'k2'})
        for record in user_records:
            record.write({'day': 'k3'})
        other_records: list[models.BaseModel] = [other]
        other_records.pop().search([('day', '=', 'k4')])
        other_records.pop().sudo().write({'day': 'k5'})
        aliased: Records = [users]
        for aliased_user in aliased[1:]:
            aliased_user.write({'day': 'k6'})
        # as without a declared type
        bare: dict = {'user': users}
        bare['user'].write({'nowhere_40': 1})
        bare.get('user').write({'nowhere_41': 1})
        # the class of the records themselves
        own = self.env['subscript_alternatives.own']
        own_values: dict[str, SubscriptAlternativesOwn] = {'a': own}
        own_values['a'].write({'nowhere_42': 1})
        own_values.get('a').write({'nowhere_43': 1})
        own_dict: OwnValues = {'own': own}
        own_dict['own'].write({'nowhere_44': 1})
        own_dict.get('own').write({'nowhere_45': 1})
        own_dicts: list[OwnValues] = [{'own': own}]
        own_dicts[0]['own'].write({'nowhere_46': 1})
        own_dicts[0].get('own').write({'nowhere_47': 1})

    def user_or_given(self, flag, given=None):
        if not flag:
            return False, False
        if given:
            return given
        return self.env['res.users'], 1

    def user_or_computed(self, flag, given):
        if not flag:
            return None, None
        if given:
            return given.compute()
        return self.env['res.users'], 1

    def user_or_false(self, flag, given):
        if not flag:
            return False, False
        if given:
            return None
        return self.env['res.users'], 1

    def one_of_three(self, flag, given):
        if flag:
            return {'rec': self.env['res.users']}
        if given:
            return {}
        return {'rec': self.env['res.partner']}

    def set_pair(self, pair=None):
        self.pair = (False, False)
        self.pair = pair

    def set_user_pair(self):
        self.pair = (self.env['res.users'], 1)

    # one whole value is not known: its item may be a record of any model
    def beside_an_unknown_value(self, flag, given):
        self.user_or_given(flag, given)[0].write({'day': 'l1'})
        self.user_or_given(flag, given)[0].search([('day', '=', 'l2')])
        self.user_or_given(flag, given)[0].sudo().write({'day': 'l3'})
        self.user_or_given(flag, given)[0].filtered(lambda r: r.write({'day': 'l4'}))
        self.user_or_given(flag, given)[0][0].write({'day': 'l5'})
        (self.user_or_given(flag, given)[0] | self).write({'day': 'l6'})
        for given_user in self.user_or_given(flag, given)[0]:
            given_user.write({'day': 'l7'})
        self.user_or_computed(flag, given)[0].write({'day': 'm1'})
        self.user_or_computed(flag, given)[0].search([('day', '=', 'm2')])
        self.user_or_computed(flag, given)[0].sudo().write({'day': 'm3'})
        for computed_user in self.user_or_computed(flag, given)[0]:
            computed_user.write({'day': 'm4'})
        whole = self.user_or_computed(flag, given)
        whole[0].write({'day': 'm5'})
        self.pair[0].write({'day': 'n1'})
        # all are known
        self.user_or_false(flag, given)[0].write({'nowhere_50': 1})
        self.user_or_false(flag, given)[0].sudo().search([('nowhere_51', '=', 1)])
        self.one_of_three(flag, given)['rec'].write({'nowhere_52': 1})


class SubscriptAlternativesOther(models.Model):
    _name = 'subscript_alternatives.other'
    _description = 'Subscript Alternatives Other'

    link_id = fields.Many2one('res.partner')
