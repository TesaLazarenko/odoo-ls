# A value with a diagnostic in an attribute assignment the evaluation retries is reported once, asserted by
# tests/diagnostics/retried_attributes.rs: one case per line, which must stay unique and ASCII-only.
from odoo import fields, models


def one_arg(a):
    return a.unknown


class RetriedAttributes(models.Model):
    _name = 'retried.attributes'
    _description = 'Retried Attributes'

    def retried(self):
        self.retry_a, self.retry_b = self.retry_b, self.env['unknown.retry'].id
        self.retry_c, self.retry_d = self.env['unknown.second'].id, self.retry_c
        self.retry_e = self.env['unknown.single'].id
        self.retry_f, self.retry_g = self.retry_g, one_arg(1, 2, 3)
