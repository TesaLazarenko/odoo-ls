# Odoo types that Odoo declares through TYPE_CHECKING imports (19/20: odoo/orm/*).
from odoo import api, fields, models
from odoo.http import request


class TcProbe(models.Model):
    _name = 'tc.probe'
    _description = 'TYPE_CHECKING probe'

    name = fields.Char()
    total = fields.Integer(compute='_compute_total')

    @api.depends('name')
    def _compute_total(self):
        for rec in self:
            rec.total = 1

    def probe(self):
        self.pool.descendants()  # 19: Registry (models.py: TYPE_CHECKING import in 19/20)
        self.env.registry.descendants()  # 20: Registry of the environment
        self._fields['name'].convert_to_cache()  # 21: Field
        self.env.cr.execute()  # 22: BaseCursor.execute
        self.env.cr.fetchall(1)  # 23: psycopg2 cursor method (_CursorProtocol in 19/20)
        self._compute_total(1)  # 24: through @api.depends (Decorator = Callable[[C], C])
        request.make_response()  # 25: odoo.http.request
        request.env.cr.execute()  # 26
        self.env.transaction.reset(1, 2, 3)  # 27: Transaction
