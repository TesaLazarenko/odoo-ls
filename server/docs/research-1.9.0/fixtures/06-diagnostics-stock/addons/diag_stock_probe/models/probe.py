from odoo import api, fields, models
from odoo.models import Model


class Probe(models.Model):
    _name = 'diag.probe'
    _description = 'probe'

    name = fields.Char()

    def p01_init_force(self):
        # OLS01009? ir.config_parameter.init(force=True) - base IrConfigParameter.init(self, force=False)
        self.env['ir.config_parameter'].init(force=True)

    def p02_x_field(self):
        # x_ field: a manual field (ir.model.fields, state manual)
        self.env['res.partner'].create({'name': 'a', 'x_custom': 1})

    def p03_x_model(self):
        # x_ model: a manual model (ir.model, state manual)
        return self.env['x_custom_model'].search([])

    def p04_unbound_write(self):
        # odoo.models.Model.write called with the record as first argument
        partner = self.env['res.partner'].browse(1)
        Model.write(partner, {'name': 'b'})

    def p05_and_guard(self):
        # model of a module outside dependencies, guarded in the same `and`
        if 'sale.order' in self.env and self.env['sale.order'].search_count([]):
            return True
        return False

    def p06_or_guard(self):
        if 'sale.order' not in self.env or not self.env['sale.order'].search_count([]):
            return False
        return True

    def p07_field_and_guard(self):
        partner = self.env['res.partner'].browse(1)
        return 'sale_order_ids' in partner._fields and partner.sale_order_ids

    def p08_unknown_module_guard(self):
        # model of a module that is not in the addons paths (Enterprise), behind a check of that module
        if 'documents.document' in self.env:
            return self.env['documents.document'].search([])
        return None

    def p09_unknown_module_state(self):
        if self.env['ir.module.module']._get('account_accountant').state == 'installed':
            self.env['res.config.settings'].create({'invoicing_switch_threshold': False})

    def p10_import_xmlid(self):
        return self.env.ref('__import__.my_record')

    def p11_basemodel_return(self) -> models.BaseModel:
        return self.env['res.partner'].browse(1)

    def p12_basemodel_annot(self):
        self.p11_basemodel_return().write({'name': 'c'})


class ProbeAbstract(models.AbstractModel):
    _name = 'diag.probe.mixin'
    _description = 'mixin'

    total = fields.Integer(compute='_compute_total')

    @api.depends('line_ids')
    def _compute_total(self):
        for rec in self:
            rec.total = 0
