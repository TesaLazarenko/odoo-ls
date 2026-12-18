from odoo import api, fields, models, _, tools
from odoo import SUPERUSER_ID, Command, _lt


class ArchEvalHooksModel(models.Model):
    _name = "pygls.tests.arch_eval_hooks_model"
    _description = "Model dedicated to exercising python_arch_eval_hooks.rs hooks not covered elsewhere"

    test_int = fields.Integer()

    def chain_methods(self):
        sudo_res = self.sudo()
        with_env_res = self.with_env(self.env)
        with_company_res = self.with_company(1)
        with_context_res = self.with_context(lang="en_US")
        with_prefetch_res = self.with_prefetch()
        filtered_res = self.filtered(lambda r: r.test_int)
        filtered_domain_res = self.filtered_domain([("test_int", ">", 0)])
        exists_res = self.exists()
        browse_res = self.browse([1])
        with_user_res = self.with_user(1)
        create = self.create({"test_int": 1})
        search = self.search([("test_int", ">", 0)])
        return sudo_res, with_env_res, with_company_res, with_context_res, with_prefetch_res, filtered_res, filtered_domain_res, exists_res, browse_res

    def registry_methods(self):
        registry_getitem_res = self.env.registry["res.partner"]
        registry_prop_res = self.env.registry
        return registry_getitem_res, registry_prop_res

    def misc_fields(self):
        ids_res = self.ids
        id_res = self.id
        return ids_res, id_res

    def odoo_init_symbols(self):
        superuser_id_res = SUPERUSER_ID
        command_res = Command
        lt_res = _lt("test")
        underscore_res = _("test")
        return superuser_id_res, command_res, lt_res, underscore_res

    def ir_rule_global(self):
        self.env["ir.rule"].search([("global", "=", True)])

    # --- Fields exercising the scalar/relational Field.__get__ hooks that
    # are not already covered by other tests. ---
    test_boolean = fields.Boolean()
    test_float = fields.Float()
    currency_id = fields.Many2one("res.currency")
    test_monetary = fields.Monetary()
    test_char = fields.Char()
    test_text = fields.Text()
    test_html = fields.Html()
    test_date = fields.Date()
    test_datetime = fields.Datetime()
    test_binary = fields.Binary()
    test_image = fields.Image()
    test_selection = fields.Selection([("a", "A"), ("b", "B")])
    test_reference = fields.Reference(selection=[("res.partner", "Partner")])
    test_json = fields.Json()
    test_properties_definition = fields.PropertiesDefinition()
    test_properties = fields.Properties(definition="parent_id.test_properties_definition")
    parent_id = fields.Many2one("pygls.tests.arch_eval_hooks_model")
    child_ids = fields.One2many("pygls.tests.arch_eval_hooks_model", "parent_id")
    partner_ids = fields.Many2many("res.partner")

    def env_hook(self):
        env_res = self.env
        return env_res

    def scalar_field_types(self):
        boolean_res = self.test_boolean
        float_res = self.test_float
        monetary_res = self.test_monetary
        char_res = self.test_char
        text_res = self.test_text
        html_res = self.test_html
        date_res = self.test_date
        datetime_res = self.test_datetime
        binary_res = self.test_binary
        image_res = self.test_image
        selection_res = self.test_selection
        reference_res = self.test_reference
        json_res = self.test_json
        properties_res = self.test_properties
        properties_definition_res = self.test_properties_definition
        return (boolean_res, float_res, monetary_res, char_res, text_res, html_res, date_res,
                datetime_res, binary_res, image_res, selection_res, reference_res, json_res,
                properties_res, properties_definition_res)

    def relational_field_types(self):
        child_ids_res = self.child_ids
        partner_ids_res = self.partner_ids
        return child_ids_res, partner_ids_res


class ArchEvalNaming(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def naming(self, record: ArchEvalHooksModel, records: list[ArchEvalHooksModel]):
        own = self
        parent = super()
        kind = ArchEvalHooksModel
        partner = self.partner_ids
        either = record if self else partner
        plain = ArchEvalPlain()
        super().chain_methods()
        return own, parent, kind, partner, either, plain, records

    def make_record(self, record: ArchEvalHooksModel):
        return record.browse(1)


class ArchEvalPlain:
    pass


class ArchEvalDeclaringParameters(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def declared_payload(self, payload: list[ArchEvalHooksModel]):
        return payload


class ArchEvalOverridingParameters(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def declared_payload(self, payload):
        taken = payload
        return taken

    def write(self, vals):
        return super().write(vals)


class ArchEvalOverridingAgain(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def write(self, vals):
        written = vals
        return super().write(written)


class ArchEvalReferences(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    test_reference_two = fields.Reference(selection=[("res.partner", "Partner"), ("res.users", "User")])

    def reference_values(self):
        ref_single = self.test_reference
        ref_two = self.test_reference_two
        ref_by_method = self.env["pygls.tests.display_name_related_model"].reference
        ref_mapped = self.mapped("test_reference")
        ref_either = self.test_reference or self.test_reference_two
        return ref_single, ref_two, ref_by_method, ref_mapped, ref_either


class ArchEvalCreateByModel(models.Model):
    _name = "pygls.tests.arch_eval_create_by_model"
    _description = "create decorated with api.model"

    @api.model
    def create(self, vals):
        by_model_vals = vals
        return super().create(by_model_vals)


class ArchEvalCreateSingle(models.Model):
    _name = "pygls.tests.arch_eval_create_single"
    _description = "create decorated with api.model_create_single"

    @api.model_create_single
    def create(self, vals):
        single_vals = vals
        return super().create(single_vals)


class ArchEvalCreateMulti(models.Model):
    _name = "pygls.tests.arch_eval_create_multi"
    _description = "create decorated with api.model_create_multi"

    @api.model_create_multi
    def create(self, vals_list):
        multi_vals = vals_list
        return super().create(multi_vals)


class ArchEvalOverridingSql(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def _field_to_sql(self, alias, fname, query=None):
        return super()._field_to_sql(alias, fname, query)


class ArchEvalActionDict(models.Model):
    _name = "pygls.tests.arch_eval_action_dict"
    _description = "_for_xml_id gives the dict of the action"

    def actions(self, xml_id):
        action_by_literal = self.env["ir.actions.act_window"]._for_xml_id("base.action_partner_form")
        action_by_variable = self.env["ir.actions.actions"]._for_xml_id(xml_id)
        action_domain = action_by_literal.get("domain")
        return action_by_literal, action_by_variable, action_domain


class ArchEvalForUnpack(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def relational_fields_in_for_unpack(self):
        for record, label in ((self.child_ids, "children"), (self.partner_ids, "partners")):
            pass


class ArchEvalRegistryProps(models.Model):
    _inherit = "pygls.tests.arch_eval_hooks_model"

    def registry_props(self):
        pool_res = self.pool
        models_res = self.env.registry.models
        return pool_res, models_res
