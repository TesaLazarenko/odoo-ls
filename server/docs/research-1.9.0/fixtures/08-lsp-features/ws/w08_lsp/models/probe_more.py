from odoo import models
from . import linked_helper
from .linked_helper import LINKED
from . import zz_plain


class W08More(models.Model):
    _name = 'w08.more'
    _description = 'More'
    _rec_name = 'nope'

    def go(self, things=None):
        things = self.env['w08.thing']
        things.helper_m(1)
        things.action_confirm()
        return LINKED
