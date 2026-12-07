# Forms Odoo accepts, asserted by tests/diagnostics/minor_forms.rs: one case per line, which must stay unique
# and ASCII-only.
from odoo import api, fields, models
from odoo.tools.convert import convert_file


class MinorForms(models.Model):
    _name = 'minor_forms.record'
    _description = 'Minor Forms'

    name = fields.Char()
    line_id = fields.Many2one('minor_forms.line')
    total = fields.Integer(compute='_compute_total')

    @api.depends('name')
    def _compute_total(self):
        line = self.env['minor_forms.line'].new({'label': 'x'})
        line.label = 'y'
        for record in self:
            record.total = 0
            record.name = 'z'

    def domains(self, other_domain):
        self.search(())
        self.search((('name', '=', 'a'),))
        self.search(['|', ('name', '=', 'a'), *other_domain])
        self.search(['|', ('name', '=', 'a')])
        self.search(('name', '=', 'a'))


class MinorFormsLine(models.Model):
    _name = 'minor_forms.line'
    _description = 'Minor Forms Line'

    label = fields.Char()

    def name_checks(self, flag):
        records = self.env['minor_forms.line'] if flag else self.env['minor_forms.record']
        records.search([('label', '=', 'unchecked')])
        if records._name == 'minor_forms.line':
            records.search([('label', '=', 'a')])
            records.write({'label': 'b'})
        if records._name != 'minor_forms.line':
            return records.search([('name', '=', 'a')])
        return records._name in ('minor_forms.line',) and records.search([('label', '=', 'c')])

    def handlers(self):
        try:
            self.env.registry['minor_forms.added'] = type(self)
        except ValueError:
            self.search([('unknown_in_handler', '=', 1)])
        finally:
            del self.env.registry['minor_forms.added']

    def forward_reference(self, model_name: "no.such.model"):
        return self.env[model_name]

    def init(self, force=False):
        return super().init()

    def overrides(self):
        self.init(force=True)


class MinorFormsPop(models.Model):
    _name = 'minor_forms.pop'
    _description = 'Minor Forms Pop'

    name = fields.Char()

    def write(self, vals):
        vals.pop('extra_key', None)
        return super().write(vals)

    def use_keys(self):
        self.write({'extra_key': 1})
        self.write({'missing_key': 2})


def local_classes():
    class LocalPlain:
        pass

    class LocalModel(models.Model):
        _name = 'minor_forms.local'

    return LocalPlain, LocalModel


class MinorFormsLambda(models.Model):
    _name = 'minor_forms.lambda'
    _description = 'Minor Forms Lambda'

    name = fields.Char()
    line_id = fields.Many2one('minor_forms.line')

    def lambdas(self):
        self.filtered(lambda rec: rec.write({'unknown_in_lambda': 1}))
        self.mapped(lambda rec: rec.write({'name': 'x'}))

    def iterate(self):
        for index, rec in enumerate(self):
            rec.write({'unknown_enumerated': index})
        sorted(self)[0].write({'name': 'x'})
        for position in range(3):
            self[position].write({'unknown_position': 1})

    def accumulated(self, other):
        if other:
            self |= other
        for rec in other:
            self += rec
        self.env.ref('module_for_diagnostics.given_once')
        for rec in self:
            rec.write({'unknown_accumulated': 1})

    def made(self, model='minor_forms.line'):
        return self.env[model].create([{}])

    def use_made(self):
        records = self.made(model='minor_forms.lambda')
        (records[0] | records[1]).write({'of_another_model': 1})

    def united(self, other):
        (self.env['minor_forms.line'] | other).write({'unknown_united': 1})
        (other.sudo() | self.env['minor_forms.line']).write({'unknown_after': 1})

    def load_scenario(self):
        convert_file(self.env, 'module_for_diagnostics', 'data/scenarios/loaded.xml', None, mode='init', kind='data')
        self.env.ref('module_for_diagnostics.scenario_partner')
        self.env.ref('module_for_diagnostics.scenario_not_loaded')

    def enterprise_checks(self):
        if 'enterprise_only.model' in self.env:
            self.env['enterprise_only.model'].search([])
            self.write({'enterprise_only_field': 1})
        self.env['enterprise_other.model'].search([])
        self.write({'enterprise_unchecked_field': 1})
        if 'name' in self.env['minor_forms.record']._fields:
            self.write({'known_checked_field': 1})
        if 'enterprise_checked_field' not in self.env['minor_forms.record']._fields:
            return
        self.write({'enterprise_checked_field': 1, 'enterprise_sibling_field': 2})

    def unknown_module_checks(self, module):
        if self.env['ir.module.module']._get('ent_one').state == 'installed':
            self.env['ent_get.model'].search([])
        if self.env['ir.module.module'].sudo().search([('name', '=', 'ent_one'), ('state', '=', 'installed')]):
            self.env['ent_search.model'].search([])
        if self.env.ref('base.module_ent_one').sudo().state in ('installed', 'to upgrade'):
            self.env['ent_ref.model'].search([])
        ent_modules = self.env['ir.module.module'].sudo()
        ent_domain = [('state', '=', 'installed'), ('name', 'in', ['ent_one', 'ent_two'])]
        if ent_modules.search_count(ent_domain) > 0:
            self.env['ent_domain.model'].search([])

    def known_module_checks(self, module):
        if self.env['ir.module.module'].search([('name', '=', 'base'), ('state', '=', 'installed')]):
            self.env['ent_known_search.model'].search([])
            self.write({'ent_known_search_field': 1})
        if self.env['ir.module.module']._get('base').state == 'installed':
            self.env['ent_known_get.model'].search([])
        if self.env['ir.module.module'].search([('name', 'in', ['ent_one', 'base']), ('state', '=', 'installed')]):
            self.env['ent_one_known.model'].search([])
        if self.env['ir.module.module'].search(['|', ('name', '=', 'ent_one'), ('state', '=', 'installed')]):
            self.env['ent_or.model'].search([])
        if self.env['ir.module.module'].search([('name', '=', 'ent_one')]):
            self.env['ent_no_state.model'].search([])

    def other_checks(self, module):
        if self.env.context.get('device_state') == 'installed':
            self.env['ent_context.model'].search([])
        if self.mapped('label') == ['installed']:
            self.env['ent_mapped.model'].search([])
        if module.state == 'installed':
            self.env['ent_parameter.model'].search([])
        if self.env.context.get('device_state') != 'installed':
            self.env['ir.module.module']._get('base').button_immediate_install()
        self.env['ent_installed_known.model'].search([])

    def constraint_ids(self):
        self.env.ref('module_for_diagnostics.constraint_shift').write({'label': 'a'})
        self.env.ref('module_for_diagnostics.constraint_bikes_bike_declared').write({'label': 'b'})
        self.env.ref('module_for_diagnostics.constraint_shift').write({'ent_label': 'c'})
        self.env.ref('module_for_diagnostics.constraint_bikes_bike_uniq').write({'name': 'd'})
        self.env.ref('module_for_diagnostics.constraint_typo')
        self.env.ref('module_for_diagnostics.constraint_bikes_bike')

    def operands(self, records=None, name=None):
        last = self.line_id and self.env['res.partner'].browse(1)
        if last:
            last.write({'email': 'and_last'})
            last.search([('email', '=', 'and_last')])
        (self.line_id and self.env['res.partner'].browse(1)).write({'email': 'and_inline'})
        last.write({'and_unknown': 1})
        given = records or self
        given.write({'or_default': 1})
        given.search([('or_default', '=', 1)])
        records = records or self
        records.write({'or_rebound': 1})
        (self.env.context.get('rec') or self).write({'or_context': 1})
        self.env[self.env.context.get('m') or 'minor_forms.record'].search([('or_model', '=', 1)])
        self.env[name or 'minor_forms.record'].write({'or_named': 1})
        (getattr(self, 'foo', None) or self).write({'or_getattr': 1})
        (self['line_id'] or self).write({'label': 'or_item'})
        (self.line_id or self.env['minor_forms.line'].browse(1)).write({'or_known': 1})
        (self.search([]) or self).write({'or_same': 1})


MIXINS = ['minor_forms.line']
MIXINS += []


class MinorFormsMixins(models.Model):
    _name = 'minor_forms.mixins'
    _description = 'Minor Forms Mixins'
    _inherit = MIXINS

    def search_inherited(self):
        self.search([('label', '=', 'inherited')])
