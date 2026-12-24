from odoo import api, fields, models, _, Command  # noqa: F401

class DemoModel(models.Model):
    _name = 'x_test_model' # OLS03303

    def method(self):
        self.env["x_test_model_m2o"].search([("x_other_model.x_name","=",self.name)])

    def record_values(self):
        # The values of a model defined in XML only: its XML fields and the fields of BaseModel
        self.env["x_test_model_m2o"].create({"x_name": "x", "x_other_model": False, "display_name": "x"})
        self.env["x_test_model_m2o"].write({"x_unknown_field": "x"}) # OLS03014
        # The fields of the delegated model are fields of the delegating model
        self.env["x_delegating_model"].create({"own_field": "x", "parent_only_field": "x", "parent_id": False})
        self.env["x_delegating_model"].write({"unknown_field": "x"}) # OLS03014


    def checked_model_values(self, flag):
        # A check of `_name` excludes a model defined in XML as it does a model of a class
        records = self.env["x_test_model_m2o"] if flag else self.env["x_delegating_model"]
        if records._name == "x_delegating_model":
            records.write({"own_field": "x"})
        records.write({"own_field": "x"}) # OLS03014

    def magic_fields(self):
        # A model defined in XML has the magic fields the registry gives every model
        self.env["x_test_model_m2o"].search([("create_uid", "=", 1), ("write_date", "<", False), ("id", "=", 1), ("display_name", "=", "x")])
        self.env["x_test_model_m2o"].search([("create_uid.login", "=", "admin"), ("write_uid.no_such_field", "=", 1)]) # OLS03011
        self.env["x_test_model_m2o"].search([("no_magic_field", "=", 1)]) # OLS03011
        return self.env["x_test_model_m2o"].create_uid

    def twice_declared_comodel(self):
        # the comodel is declared by two classes: the path goes through it all the same
        self.env["x_test_model_m2o"].search([("x_twice_id.twice_name", "=", 1), ("x_twice_id.twice_other", "=", 1)])
        self.env["x_test_model_m2o"].search([("x_twice_id.no_such_field", "=", 1)]) # OLS03011

    def csv_ir_model(self):
        # the field of an `ir.model.fields` record whose `model_id` is an `ir.model` record of a CSV file
        self.env["x_test_model"].search([("x_csv_ref", "=", "x")])
        self.env["x_test_model"].search([("x_csv_no_ref", "=", "x")]) # OLS03011
