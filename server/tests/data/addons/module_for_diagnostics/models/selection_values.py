from odoo import api, fields, models

STATES = [("draft", "Draft"), ("done", "Done")]
APPENDED = [("draft", "Draft")]
APPENDED.append(("done", "Done"))
ADDED = [("draft", "Draft")]
ADDED += [("done", "Done")]


class SelectionDoc(models.Model):
    _name = 'selection_values.doc'
    _description = 'Selection Doc'

    state = fields.Selection([("draft", "Draft"), ("sent", "Sent")], default="draft")
    of_constant = fields.Selection(selection=STATES)
    of_sum = fields.Selection(STATES + [("gone", "Gone")])
    of_appended = fields.Selection(APPENDED)
    of_added = fields.Selection(ADDED)
    of_method = fields.Selection("_get_values")
    of_function = fields.Selection(lambda self: self._get_values())
    of_related = fields.Selection(related="other_id.kind")
    other_id = fields.Many2one("selection_values.other")
    name = fields.Char()

    def _get_values(self):
        return [("a", "A")]

    def compare(self, number):
        if self.state == "draft" or self.state != "sent" or self.state == "added":
            return True
        if self.state == "dratf":  # OLS03035
            return True
        if "lost" != self.state:  # OLS03035
            return True
        if self.state in ("draft", "nope"):  # OLS03035
            return True
        if self.state not in ["sent", False, number]:
            return True
        if self.state == "" or self.state == number or not self.state:
            return True
        if self.other_id.kind == "threee":  # OLS03035
            return True
        return self.filtered(lambda doc: doc.state == "closed")  # OLS03035

    def compare_others(self):
        if self.of_constant == "done" or self.of_sum == "gone" or self.of_sum == "draft":
            return True
        if self.of_constant == "gone":  # OLS03035
            return True
        if self.of_sum == "lost":  # OLS03035
            return True
        if self.of_appended == "done" or self.of_added == "done":
            return True
        return self.of_method == "b" or self.of_function == "b" or self.of_related == "b" or self.name == "b"

    def give(self, flag):
        self.state = "sent"
        self.state = "snet"  # OLS03035
        self.state = "draft" if flag else "never"  # OLS03035
        self.state = False
        self.write({"state": "added", "name": "any"})
        self.write({"state": "adedd"})  # OLS03035
        self.create([{"state": "nothing"}])  # OLS03035
        self.new({"state": "nothing"})

    def search_docs(self, state):
        self.search([("state", "=", "sent"), ("state", "in", ["draft", "added"]), ("state", "=", state)])
        self.search([("state", "=", "sned")])  # OLS03035
        self.search([("state", "in", ("draft", "sned"))])  # OLS03035
        self.search([("other_id.kind", "!=", "four")])  # OLS03035
        self.search([("state", "like", "dra")])

    @api.model
    def write(self, vals: "api.ValuesType"):
        if vals.get("name"):
            vals["state"] = "wrong"  # OLS03035
        return super().write(vals)


class SelectionDocExtension(models.Model):
    _inherit = 'selection_values.doc'

    state = fields.Selection(selection_add=[("added", "Added"), ("sent",)])


class SelectionOther(models.Model):
    _name = 'selection_values.other'
    _description = 'Selection Other'

    kind = fields.Selection([("one", "One"), ("two", "Two")])
    doc_ids = fields.One2many("selection_values.doc", "other_id")

    def action_of_other(self):
        return True


class SelectionMixin(models.AbstractModel):
    _name = 'selection_values.mixin'
    _description = 'Selection Mixin'

    kind = fields.Selection([("one", "One")])

    def compare(self):
        return self.kind == "added by a heir"


class SelectionCopied(models.Model):
    _name = 'selection_values.copied'
    _description = 'Selection Copied'

    kind = fields.Selection([("one", "One")])
    level = fields.Selection([("low", "Low")])

    def compare(self):
        if self.level == "hihg":  # OLS03035
            return True
        return self.kind == "of_copy"


class SelectionCopy(models.Model):
    _name = 'selection_values.copy'
    _inherit = 'selection_values.copied'
    _description = 'Selection Copy'

    kind = fields.Selection(selection_add=[("of_copy", "Of Copy")], ondelete={"of_copy": "cascade"})


def action_set_later(self):
    return True


setattr(SelectionOther, 'action_set_later', action_set_later)
