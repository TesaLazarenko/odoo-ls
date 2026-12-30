# Texts that are never translated, asserted by tests/diagnostics/lost_translations.py: one case per statement, found by its
# line, which must stay unique and ASCII-only.
from odoo import _, fields, models
from odoo.exceptions import AccessDenied, MissingError, UserError, ValidationError
from odoo.tools.translate import LazyTranslate

_lt = LazyTranslate(__name__)

LOADED = _("Loaded")
LATER = _lt("Later")
CALLED = lambda: _("Called later")
SILENCED = _("Silenced")  # noqa: OLS03046


class LostTranslations(models.Model):
    _name = "module_for_diagnostics.lost_translations"
    _description = "Lost translations"

    name = fields.Char(string=_("Label"))
    code = fields.Char(default=lambda self: _("New"))

    def texts(self, name, ok, reasons):
        _(f"Hello {name}")
        _(f"Hello")
        _("One " f"two {name}")
        _("Hello %s" % name)
        _("Hello later %s") % name
        _(name % ok)
        _("Hello {}".format(name))
        _("Hello later {}").format(name)
        _("Hello " + name)
        _(name + " and " + name)
        _("Hello " + "world")
        _(name + ok)
        _("Yes" if ok else "No")
        _("Yes") if ok else _("No")
        _("Yes" if ok else name)
        _(reasons[name][0])
        _lt(f"Lazy {name}")
        self.env._("Env %s" % name)
        self.env._("Env %s", name)

    def errors(self, name, exc):
        raise UserError("No stock")
        raise UserError(_("No stock"))

    def more_errors(self, name, exc, advice):
        UserError(f"No {name}")
        UserError(_("No %s", name))
        ValidationError("No %s" % name)
        ValidationError("No text {}".format(name))
        MissingError(name + " is missing")
        MissingError(_("Missing") + " " + name)
        UserError(f"{exc.args[0]}: {advice}")
        UserError("%(name)s: {advice}" % exc)
        UserError("%s: %s" % ("texts", advice))
        UserError("Adyen: " + _("wrong key"))
        UserError(name)
        AccessDenied("Wrong password")
        UserError("Silenced")  # noqa: OLS03045
        ValueError("Not for the user")
