from odoo.tests import common


class TestEnvRef(common.TransactionCase):

    def test_env_ref(self):
        # the tests of a module refer to optional modules behind a runtime check: no OLS05078
        self.env.ref('module_1.xml_test_model')
        self.env.ref('module_for_diagnostics.bike_wheel_DOES_NOT_EXIST') # OLS05001
