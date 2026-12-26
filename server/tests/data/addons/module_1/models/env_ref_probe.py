from odoo import fields, models


class EnvRefProbe(models.Model):
    _name = "module_1.env_ref_probe"
    _description = "Env Ref Probe"

    name = fields.Char()
    probe_amount = fields.Integer()

    def probe(self):
        record = self.env.ref("module_1.inherits_concrete_probe_record")
        view = self.env.ref("module_1.inherits_concrete_probe_view")
        model = self.env.ref("module_1.model_module_1_env_ref_probe")
        company = self.env.ref("base.main_company")
        menu = self.env.ref("base.menu_administration")
        module = self.env.ref("base.module_base")
        field = self.env.ref("base.field_res_partner__name")
        selection = self.env.ref("base.selection__res_partner__type__contact")
        group = self.env.ref("base.group_user", raise_if_not_found=False)
        positional = self.env.ref("base.group_user", False)
        csv_row = self.env.ref("module_1.env_ref_csv_row")
        asset = self.env.ref("module_1.env_ref_asset")
        deleted = self.env.ref("module_1.env_ref_deleted")
        multi = self.env.ref("module_1.env_ref_multi")
        unknown = self.env.ref("module_1.no_such_record")
        record.use_target_value
        self.env.ref("base.main_company").currency_id
        return record, view, model, company, menu, module, field, selection, group, positional, csv_row, asset, deleted, multi, unknown

    def descriptor_probe(self):
        on_class = EnvRefProbe.name
        on_instance = self.name
        return on_class, on_instance

    def mapped_probe(self):
        companies = self.env["res.partner"].mapped("company_id")
        names = self.env["res.partner"].mapped("name")
        currencies = self.env["res.partner"].mapped("company_id.currency_id")
        return companies, names, currencies

    def read_probe(self):
        rows = self.search_read([], ["name"])
        first_name = rows[0]["name"]
        read_rows = self.read(["name"])
        read_name = read_rows[0]["name"]
        return rows, first_name, read_rows, read_name

    def amount_probe(self):
        self.search([("probe_amount", ">", 1)])
        return self.env["module_1.env_ref_probe"].probe_amount

    def narrowed_probe(self):
        if isinstance(self.probe_amount, int):
            return self.probe_amount.bit_length()
        return self.probe_amount

    def unknown_hook_probe(self, xml_id):
        mapped_any = self.env["res.partner"].mapped(lambda p: p.name)
        ref_any = self.env.ref(xml_id)
        self.env["res.partner"].mapped(lambda p: p.name)(1, 2, 3)
        self.env.ref(xml_id)(1, 2, 3)
        return mapped_any, ref_any


    def overload_fallback_probe(self, xml_id, field_name):
        lambda_result = self.env["res.partner"].mapped(lambda p: p.name)
        variable_result = self.env["res.partner"].mapped(field_name)
        ref_variable = self.env.ref(xml_id)
        ref_unknown = self.env.ref("module_1.no_such_record_for_fallback")
        ref_optional = self.env.ref(xml_id, raise_if_not_found=False)
        # guards of the fallback: the stubs accept these calls
        mapped_unknown_field = self.env["res.partner"].mapped("no_such_field")
        mapped_keyword = self.env["res.partner"].mapped(func=field_name)
        ref_flag = self.env.ref(xml_id, raise_if_not_found=field_name)
        ref_positional = self.env.ref(xml_id, False)
        # overload selection does not tell Literal[True] from Literal[False]: today's (imprecise) result
        ref_true = self.env.ref(xml_id, raise_if_not_found=True)
        return (lambda_result, variable_result, ref_variable, ref_unknown, ref_optional,
                mapped_unknown_field, mapped_keyword, ref_flag, ref_positional, ref_true)

    def xml_id_probe(self):
        # an index of a call that gives `tuple[str, int] | tuple[Literal[False], Literal[False]]`
        res_id = self.env["ir.model.data"]._xmlid_to_res_id("base.main_company")
        return res_id
