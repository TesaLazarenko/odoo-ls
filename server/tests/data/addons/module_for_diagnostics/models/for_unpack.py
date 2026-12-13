from odoo import fields, models


class ForUnpack(models.Model):
    _name = 'for.unpack'
    _description = 'relational fields and bound methods unpacked in a for loop'

    partner_ids = fields.Many2many('for.unpack')

    def helper(self):
        return 1

    def run(self):
        for method, label in ((self.helper, 'a'), (self.partner_ids.helper, 'b')):
            method()
        for record, label in ((self.partner_ids, 'a'), (self.partner_ids, 'b')):
            record.helper()
        for single, label in ((self.helper, 'a'),):
            single()
        for through_field, label in ((self.partner_ids.helper, 'b'),):
            through_field()
        for direct in (self.helper, self.helper):
            direct()
        bound = self.helper
        bound()
