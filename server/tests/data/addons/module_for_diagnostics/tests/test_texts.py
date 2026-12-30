from odoo import _
from odoo.exceptions import UserError


def texts(name):
    _(f"Hello {name}")
    UserError("No stock")
    _("Two %s %s", name)
