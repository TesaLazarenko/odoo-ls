from odoo import fields, models


class PropertiesHolder(models.Model):
    _name = 'module_for_diagnostics.properties_holder'
    _description = 'Properties Holder'

    definition = fields.PropertiesDefinition()
    parent_id = fields.Many2one('module_for_diagnostics.properties_holder')
    props = fields.Properties(definition='parent_id.definition')

    def search_properties(self):
        self.search([('props.my_prop', '=', 1)])
        self.search([('parent_id.props.prop_2', 'in', [1, 2])])
        self.search([('props', '=', False)])  # OLS03030
        self.search([('props.my_prop.name', '=', 1)])  # OLS03030
        self.search([('props.My-Prop', '=', 1)])  # OLS03030
        self.search([('props.my_prop', 'ilike', 'x')])

    def search_properties_operator(self):
        self.search([('props.my_prop', 'child_of', 1)])
