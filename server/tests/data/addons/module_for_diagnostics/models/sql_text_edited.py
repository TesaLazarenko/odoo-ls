# Edited by tests/diagnostics/sql_text.rs.
from odoo import http, models
from odoo.http import request

from .sql_text_base import SqlBaseController
from .sql_text_middle import SqlMiddleController  # noqa: F401


class SqlTextEdited(models.Model):
    _inherit = "module_for_diagnostics.sql_text_base"

    def titles(self):
        self.env.cr.execute(f"e1 '{self.title}'")


class SqlEditedController(SqlBaseController):

    @http.route()
    def show(self, number):
        request.env.cr.execute(f"e2 {number}")
