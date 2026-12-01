# The ORM bases have no `_name`: values, domains and orders on them are not checked, asserted by
# tests/diagnostics/orm_bases.rs: one case per line, which must stay unique and ASCII-only.
from odoo import fields, models
from odoo.models import Model


class OrmBases(models.Model):
    _name = 'orm_bases.record'
    _description = 'ORM Bases'

    name = fields.Char()

    def base_returning(self) -> models.BaseModel:
        return self

    def orm_bases(self, records):
        record = self.browse(1)
        Model.write(record, {'unknown_base_write': 'b'})
        self.base_returning().write({'unknown_annotated_write': 'c'})
        self.base_returning().search([('unknown_annotated_domain', '=', 1)], order='unknown_annotated_order')
        if isinstance(records, models.BaseModel):
            records.write({'unknown_narrowed_write': 'd'})
        self.write({'unknown_own_write': 'e'})
