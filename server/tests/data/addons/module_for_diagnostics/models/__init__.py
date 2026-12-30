from . import bike_parts_wheel
from . import access_operator
from . import compute_sql
from . import magic_fields
from . import domain_operators
from . import model_order
from . import rec_name
from . import werkzeug_urls
from . import search_order
from . import search_domain
from . import record_values
from . import properties_domain
from . import manual_names
from . import orm_bases
from . import abstract_fields
from . import minor_forms
from . import safe_imports
from . import loop_models
from . import guards
from . import targets
from . import value_types
from . import field_lambdas
from . import reference_values
from . import format_strings
from . import missing_members
from . import for_unpack
from . import subscript_alternatives
from . import annotated_records_defs
from . import annotated_records

from odoo import fields, models


class InitPackageUnknownModels(models.Model):
    _name = 'init.package.unknown.models'
    _inherit = ['init.unknown.inherited'] # OLS03002

    partner_id = fields.Many2one('init.unknown.comodel') # OLS03016

    def use_unknown_model(self):
        return self.env['init.unknown.env'] # OLS03002
from . import inherited_computes
from . import retried_attributes
from . import setattr_fields
from . import selection_values
from . import field_classes
from . import orm_call_args
from . import python_types
from . import source_errors
from . import lost_translations
from . import sql_queries
from . import sql_text
from . import sql_text_base
from . import sql_text_middle
from . import sql_text_edited
