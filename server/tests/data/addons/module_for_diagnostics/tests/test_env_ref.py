import unittest

from odoo.tests import common


class TestEnvRef(common.TransactionCase):

    def test_env_ref(self):
        # an optional module without a runtime check: the test fails when it is not installed
        self.env.ref('module_1.xml_test_model') # OLS05078
        self.env.ref('module_for_diagnostics.bike_wheel_DOES_NOT_EXIST') # OLS05001

    def test_after_skip(self):
        if not self.env['ir.module.module'].search([('name', '=', 'module_1'), ('state', '=', 'installed')]):
            self.skipTest("module_1 is required")
        self.env.ref('module_1.xml_test_model')

    def test_ensure_installed(self):
        self.ensure_installed('module_1')
        self.env.ref('module_1.xml_test_model')

    def test_guarded_branch(self):
        if self.env.ref('module_1.xml_test_model', raise_if_not_found=False):
            self.env.ref('module_1.xml_test_model')
        if 'module_1.env_ref_probe' in self.env:
            self.env.ref('module_1.xml_test_model')

    def test_try(self):
        try:
            self.env.ref('module_1.xml_test_model')
        except ValueError:
            pass

    @unittest.skipUnless(False, "module_1 is required")
    def test_skip_decorator(self):
        self.env.ref('module_1.xml_test_model')

    def test_other_checks(self):
        if hasattr(self.env['res.partner'], 'x_field'):
            self.env.ref('module_1.xml_test_model')
        if self.env.user.has_group('module_1.some_group'):
            self.env.ref('module_1.xml_test_model')

    def test_model(self):
        self.env['module_1.env_ref_probe'] # OLS03001
        if 'module_1.env_ref_probe' in self.env:
            self.env['module_1.env_ref_probe']


class TestGuardedClass(common.TransactionCase):

    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        if cls.env['ir.module.module']._get('module_1').state != 'installed':
            cls.skipTest(cls, "module_1 is required")

    def test_ref(self):
        self.env.ref('module_1.xml_test_model')
        self.env['module_1.env_ref_probe']
