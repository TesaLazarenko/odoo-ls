from odoo import api, fields, models, _, tools  # noqa: F401
from odoo.tests.common import Form # OLS03301, OLS02003
from odoo.tests import common

class BaseTestModel(models.Model):
    _inherit = "pygls.tests.base_test_model"
    test_int = fields.Integer(compute="_compute_something")
    diag_id = fields.Many2one("module_1.diagnostics_model")

    def _compute_something(self):
        return super()._compute_something()

class Module2CustomModel(models.Model):
    _name = "module_2.custom_model"
    _description = "Module 2 Custom Model"

    diag_id = fields.Many2one("module_1.diagnostics_model")

class TestEmptyModel(models.Model):
    _name = "module_2.empty_model"


class A(common.Form): # OLS01001, OLS03301

    def test(self):
        Form = common.Form # OLS03301


from odoo.tools import ormcache, cache  # Ok up to 19.x, deprecated since 20.0  # noqa: F401


class ArchEvalReferenceAdd(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    # a 1-tuple only reorders the selection
    test_reference = fields.Reference(selection_add=[("res.users", "User"), ("res.partner",)])

    def reference_in_module_2(self):
        ref_in_module_2 = self.test_reference
        return ref_in_module_2
