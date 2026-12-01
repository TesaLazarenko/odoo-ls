from odoo import api, fields, models


class ProbeLine(models.Model):
    _name = 'diag.probe.line'
    _description = 'line'
    _sql_constraints = [('name_uniq', 'unique(name)', 'unique')]

    name = fields.Char()
    res_id = fields.Integer()
    res_model = fields.Char()


class ProbeHolder(models.Model):
    _name = 'diag.probe.holder'
    _description = 'holder'

    # Odoo supports integer inverses (res_model/res_id), as rating.rating.parent_res_id
    line_ids = fields.One2many('diag.probe.line', 'res_id', domain=[('res_model', '=', 'diag.probe.holder')])
    total = fields.Integer(compute='_compute_total')

    @api.depends('line_ids')
    def _compute_total(self):
        for holder in self:
            line = self.env['diag.probe.line'].new({'name': 'x'})
            holder.total = len(line.name)
            line.res_id = False  # a field of a new record of another model, not of `holder`

    def refs(self):
        return (
            self.env.ref('diag_stock_probe.cat_short'),  # the CSV row with 2 values of 3: Odoo loads it
            self.env.ref('diag_stock_probe.constraint_diag_probe_line_name_uniq'),  # built by the registry
        )

    def local_class(self):
        class Helper:  # a plain class in a function (not a model)
            pass
        return Helper
