from odoo import fields, models

if fields:
    DUP = 1
else:
    DUP = 2


class W08Compl(models.Model):
    _name = 'w08.compl'
    _description = 'Compl'

    secret = fields.Char(groups='w08_lsp.w08_group')

    def go(self):
        things = self.env['w08.thing'].search([])
        names = [t.name for t in things]
        with self.env.cr.savepoint():
            things.action_confirm()
        if self.env.user.has_group('w08_lsp.w08_group'):
            return names
        return [n for n in names]
