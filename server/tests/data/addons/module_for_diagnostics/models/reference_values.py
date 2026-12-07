from odoo import fields, models


class ReferenceValuesFirst(models.Model):
    _name = 'reference_values.first'

    def need(self):
        pass


class ReferenceValuesLast(models.Model):
    _name = 'reference_values.last'

    def need(self, value):
        pass


class ReferenceValuesRecord(models.Model):
    _name = 'reference_values.record'

    ref_id = fields.Reference(selection=[('reference_values.first', 'First'), ('reference_values.last', 'Last')])
    wheel_ref = fields.Reference(selection=[('bike_parts.wheel', 'Wheel')])

    def calls(self):
        self.ref_id.need(1)
        self.ref_id.need()
        self.ref_id.browse(1, 2, 3)
