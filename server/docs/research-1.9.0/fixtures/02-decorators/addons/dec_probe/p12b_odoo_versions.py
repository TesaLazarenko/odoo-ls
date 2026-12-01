# 12b. Odoo decorators that exist only in some versions: api.returns (17/18), api.readonly (18+)
from collections import OrderedDict

from odoo import api, models


class DecProbeB(models.Model):
    _name = 'dec.probe.b'
    _description = 'Decorators probe b'

    @api.returns('self', lambda value: value.id)
    def _ret(self) -> OrderedDict:
        return OrderedDict()

    @api.readonly
    def _ro(self, x) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self._ret().move_to_end()                # L20 probe
        self._ro(1).move_to_end()                # L21 probe
        self._ro()                               # L22 real error
