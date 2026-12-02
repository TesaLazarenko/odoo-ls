# Models declared in a loop with an f-string `_name`, asserted by tests/diagnostics/loop_models.rs: one case per
# line, which must stay unique and ASCII-only.
from odoo import fields, models

LOOP_MODELS = [('integer', fields.Integer()), ('char', fields.Char())]

for loop_name, loop_field in LOOP_MODELS:
    class LoopModel(models.Model):
        _name = f'loop_models.{loop_name}'
        _description = loop_name

        value = loop_field


class LoopModelsUser(models.Model):
    _name = 'loop_models_user.record'
    _description = 'Loop Models User'

    integer_id = fields.Many2one('loop_models.integer')

    def use_loop_models(self):
        self.env['loop_models.char'].search([])
        self.env['loop_modelsx.char'].search([])
        self.env.ref('module_for_diagnostics.model_loop_models_char')
        self.env.ref('module_for_diagnostics.model_loop_modelsx_char')
