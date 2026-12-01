from odoo import models


class NfMixin(models.AbstractModel):
    _name = 'nf.mixin'
    _description = 'nf'

    def r01(self, flag):
        # two models through a ternary: a flow merge, not union alternatives
        recs = self.env['res.users'] if flag else self.env['res.partner']
        return recs.search([('login', '=', 'x')])  # L11 login is on res.users only

    def r02(self, flag):
        recs = self.env['res.users'] if flag else self.env['res.partner']
        if recs._name == 'res.users':
            return recs.search([('login', '=', 'x')])  # L16 narrowed by _name at run time
        return recs.search([('is_company', '=', True)])  # L17 both have is_company

    def r03(self, flag):
        recs = self.env['res.partner']
        if flag:
            recs = self.env['res.users']
        if isinstance(recs, type(self.env['res.users'])):
            return recs.search([('login', '=', 'x')])  # L24
        return False

    def r04(self, value):
        # a value of unknown type narrowed to BaseModel
        if isinstance(value, models.BaseModel):
            return value.search([('zz_nonexistent', '=', 1)])  # L30 model unknown: silent expected
        return False

    def r05(self):
        # a known recordset narrowed to BaseModel: does the model survive?
        recs = self.env['res.partner']
        if isinstance(recs, models.BaseModel):
            return recs.search([('zz_nonexistent', '=', 1)])  # L37 pyright keeps res.partner: OLS03011 wanted
        return False

    def r06(self):
        recs = self.env['res.partner']
        if not isinstance(recs, models.Model):
            return False
        return recs.search([('zz_nonexistent', '=', 1)])  # L44

    def r07(self, flag):
        recs = self.env['res.users'] if flag else self.env['res.partner']
        recs.write({'login': 'x'})  # L48 vals checked against both?
        if recs._name == 'res.users':
            recs.write({'login': 'x'})  # L50

    def r08(self, flag):
        recs = self.env['res.partner']
        if flag:
            recs = self.env['res.users']
            raise ValueError()
        return recs.search([('login', '=', 'x')])  # L57 only res.partner: OLS03011 honest

    def r09(self, flag):
        model = 'res.users' if flag else 'res.partner'
        recs = self.env[model]
        return recs.search([('login', '=', 'x')])  # L62

    def r10(self, value):
        if isinstance(value, models.BaseModel):
            value.write({'name': 'x'})  # L66
            return value.search([('name', '=', 'x')])  # L67 real field of the unknown model
        return False

    def r11(self):
        recs = self.env['res.partner']
        if isinstance(recs, models.BaseModel):
            return recs.filtered_domain([('is_company', '=', True)])  # L73 partner field
        return False

    def r12(self, value):
        assert isinstance(value, models.Model)
        return value.search_count([('state', '=', 'draft')])  # L78

    def r13(self, value):
        if not isinstance(value, models.BaseModel):
            return False
        return value.read(['name'])  # L83

    def r14(self):
        # a mixin method that narrows `self` by `_name`
        if self._name == 'res.partner':
            return self.search([('is_company', '=', True)])  # L88
        if 'is_company' in self._fields:
            return self.search([('is_company', '=', True)])  # L90
        return self.search([('zz_none', '=', True)])  # L91 honest OLS03011


    def r16(self, items):
        for item in items:
            recs = self.env['res.users']
            if item:
                recs = self.env['res.partner']
                continue
            recs.search([('login', '=', 'x')])  # L100 only res.users reaches here

class NfUsers(models.Model):
    _inherit = 'res.users'

    def r15(self):
        # base_setup/models/res_users.py shape: a field of a module that is not a dependency
        if 'email_normalized' not in self._fields:
            raise ValueError()
        return self.search([('email_normalized', '=', 'x')])  # L109
