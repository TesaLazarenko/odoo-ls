# Members read on records, asserted by tests/diagnostics/ols03034.rs: one case per statement, found by its
# line, which must stay unique and ASCII-only.
from odoo import fields, models


class MissingMembersMixin(models.AbstractModel):
    _name = "module_for_diagnostics.missing_members_mixin"
    _description = "Mixin of missing members"

    def mixin_method(self):
        on_mixin = self.total_of_the_concrete_model
        return on_mixin


class MissingMembers(models.Model):
    _name = "module_for_diagnostics.missing_members"
    _inherit = ["module_for_diagnostics.missing_members_mixin"]
    _description = "Missing members"

    name = fields.Char()
    partner_id = fields.Many2one("res.partner")
    line_ids = fields.One2many("module_for_diagnostics.missing_members", "partner_id")

    def known(self):
        own_field = self.name
        own_method = self.mixin_method()
        of_base = self.display_name
        of_comodel = self.partner_id.email
        of_env = self.env["res.partner"].search([])
        return own_field, own_method, of_base, of_comodel, of_env

    def unknown(self, other):
        typo_field = self.nmae
        typo_method = self.mixin_metod()
        typo_on_comodel = self.partner_id.emial
        typo_on_env = self.env["res.partner"].serach([])
        for line in self.line_ids:
            typo_in_loop = line.partner_idd
        typo_on_super = super().unknown_of_super(other)
        return typo_field, typo_method, typo_on_comodel, typo_on_env, typo_in_loop, typo_on_super

    def not_reported(self, other):
        manual_field = self.x_studio_field
        if hasattr(self, "added_at_run_time"):
            checked = self.added_at_run_time
        of_unknown = other.anything
        self.cached_value = 1
        return manual_field, checked, of_unknown


class MissingMembersOfPartner(models.Model):
    _inherit = "res.partner"

    def unknown_of_its_own_model(self):
        typo_on_parent = self.parent_id.emial_of_parent
        for child in self.child_ids:
            typo_on_child = child.zipp
        return typo_on_parent, typo_on_child

    def added_with_setattr(self):
        of_added = self.env["setattr_fields.demo"].titel
        of_literal = self.env["setattr_fields.literal"].literal_title
        of_typo = self.env["setattr_fields.literal"].literal_titel
        of_local = self.env["setattr_fields.locals"].titel_in_body
        of_local_typo = self.env["setattr_fields.locals_literal"].titel_in_body
        return of_added, of_literal, of_typo, of_local, of_local_typo

    def of_partly_known_values(self, func):
        vals = {"lines": self.env["res.partner"]}
        vals["other"] = {"a": 1}
        of_mixed_dict = vals["other"].items()
        of_unknown_exit = self.either(func).any_other_member
        of_known_exit = self.known().any_other_member
        return of_mixed_dict, of_unknown_exit, of_known_exit

    def either(self, func):
        if func == "parent":
            return self.parent_id
        return self.mapped(func)

    def known(self):
        return self.parent_id

    def of_an_unknown_model(self, record: models.BaseModel):
        record.assigned_on_any_model = 1
        for records in self.grouped("parent_id").values():
            records.assigned_on_any_group = 1
        of_any_model = self.parent_id.assigned_on_any_model
        of_patched_class = self.parent_id.patched_on_the_class
        of_any_group = self.country_id.assigned_on_any_group
        return of_any_model, of_any_group, of_patched_class


models.BaseModel.patched_on_the_class = 1
