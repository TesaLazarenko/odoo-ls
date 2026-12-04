# What an assignment assigns to is validated too, asserted by tests/diagnostics/targets.rs: one case per line, which must
# stay unique and ASCII-only.
from odoo import fields, models


class TargetFirst(models.Model):
    _name = 'targets.first'
    _description = 'First'

    both_id = fields.Many2one('targets.first')

    def need(self):
        pass


class TargetLast(models.Model):
    _name = 'targets.last'
    _description = 'Last'

    both_id = fields.Many2one('targets.last')

    def need(self, value):
        pass


class Targets(models.Model):
    _name = 'targets.record'
    _description = 'Targets'
    _inherits = {'targets.first': 'first_id', 'targets.last': 'last_id'}

    first_id = fields.Many2one('targets.first', required=True, ondelete='cascade')
    last_id = fields.Many2one('targets.last', required=True, ondelete='cascade')

    def targets(self, data):
        self.env['unknown.attribute'].browse(1).name = 'a'
        data[self.env['unknown.subscript'].id] = 1
        self.env['unknown.augmented'].browse(1).name += 'a'
        for data[self.env['unknown.loop'].id] in self:
            pass
        with open('a') as data[self.env['unknown.item'].id]:
            pass
        data[self.env['unknown.first'].id], data['a'] = 1, 2
        del data[self.env['unknown.deleted'].id]
        self.env['targets.last'].browse(1).both_id = False

    def inherited(self):
        # the last of `_inherits` that has the field
        self.both_id.need(1)
        self.both_id.need()

    def created(self):
        self.env['ir.model.data'].sudo().create([{'module': 'module_for_diagnostics', 'name': 'targets_created', 'model': self._name, 'res_id': self.id}])
        self.env.ref('module_for_diagnostics.targets_created').name = 'a'
        return self.env.ref('module_for_diagnostics.targets_missing')
