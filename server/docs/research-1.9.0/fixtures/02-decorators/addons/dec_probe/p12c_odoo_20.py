# 12c. Odoo 20: api.ormcache (tools.ormcache is a deprecated module __getattr__ there)
from collections import OrderedDict

from odoo import api, models


class DecProbeC(models.Model):
    _name = 'dec.probe.c'
    _description = 'Decorators probe c'

    @api.ormcache('x')
    def _cached20(self, x) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self._cached20(1).move_to_end()          # L16 probe (Odoo 20)
        self._cached20()                         # L17 real error (Odoo 20)
