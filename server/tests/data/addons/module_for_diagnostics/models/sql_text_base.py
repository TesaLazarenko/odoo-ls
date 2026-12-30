# What tests/diagnostics/sql_text.rs edits: a field and a route that sql_text_edited.py uses.
from odoo import fields, http, models


class SqlTextBase(models.Model):
    _name = "module_for_diagnostics.sql_text_base"
    _description = "SQL text base"

    title = fields.Char()


class SqlBaseController(http.Controller):

    @http.route("/base/<int:number>")
    def show(self, number):
        return str(number)
