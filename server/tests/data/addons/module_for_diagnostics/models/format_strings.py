# Format strings of translations and loggers, asserted by tests/diagnostics/ols03032.rs: one case per
# statement, found by its line, which must stay unique and ASCII-only.
import logging

from odoo import _, models
from odoo.tools.translate import LazyTranslate

_logger = logging.getLogger(__name__)
_lt = LazyTranslate(__name__)


class FormatStrings(models.Model):
    _name = "module_for_diagnostics.format_strings"
    _description = "Format strings"

    def translations(self, name, count, values, items):
        _("Nothing to format")
        _("Later: %s") % name
        _("Kept for later: %(name)s")
        _("One %s", name)
        _("Two %s %s", name)
        _("None", name)
        _("Wide %*d", count)
        _("Wide enough %*d", 5, count)
        _("Key %(name)s", name=name)
        _("Key twice %(name)s %(name)s", name=name)
        _("Missing %(name)s %(count)d", name=name)
        _("Unused %(name)s", name=name, count=count)
        _("Dollar $(name)s", name=name)
        _("Mixed %s %(name)s", count, name=name)
        _("Key with positional %(name)s", name)
        _("Bad format %y", name)
        _("Ends with %", name)
        _("Percent 100% of %s", name)
        _("Percent 100%% of %s", name)
        _("Spread %s %s", *items)
        _("Spread keys %(name)s", **values)
        _lt("Lazy %s %s", name)
        self.env._("Env %s %s", name)
        raise ValueError(_("Nested %s %s", name))

    def loggers(self, name, count, values, level):
        _logger.info("Nothing to format")
        _logger.info("One %s", name)
        _logger.info("Two %s %s", name)
        _logger.warning("None", name)
        _logger.error("Failed to fetch origin/%", name)
        _logger.info("Progress: 50% done")
        _logger.info("Progress: 50%")
        _logger.exception("Error while sending: %s")
        _logger.warning("%(name)s has no value")
        _logger.info("Mapping %(name)s", values)
        _logger.info("Mapping twice %(name)s", values, count)
        _logger.info("Dict %s", {"a": 1})
        _logger.info("Dict alone", {"a": 1})
        _logger.log(level, "Level %s %s", name)
        _logger.log(level, "Level %s", name)
        _logger.info("Spread %s %s", *values)
        _logger.info("Extra %s", name, exc_info=True)
        logging.info("Module %s %s", name)
