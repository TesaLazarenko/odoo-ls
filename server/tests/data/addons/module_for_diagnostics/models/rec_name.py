# `_rec_name` validation, asserted by tests/diagnostics/rec_name.rs: one case per class, found by its
# `_rec_name` line, which must stay unique.
from odoo import fields, models


class RecNameCheck(models.Model):
    _name = 'rec_name_check.record'
    _description = 'Rec Name Check'
    _rec_name = 'title'

    title = fields.Char()


class RecNameInherited(models.Model):
    _inherit = 'rec_name_check.record'
    _rec_name = "title"


class RecNameUnknown(models.Model):
    _name = 'rec_name_check.unknown'
    _description = 'Rec Name Unknown'
    _rec_name = 'missing_title'

    title = fields.Char()


class RecNameMagic(models.Model):
    _name = 'rec_name_check.magic'
    _description = 'Rec Name Magic'
    _rec_name = 'display_name'


class RecNameManual(models.Model):
    _name = 'rec_name_check.manual'
    _description = 'Rec Name Manual'
    _rec_name = 'x_studio_name'


class RecNameConstant(models.Model):
    _name = 'rec_name_check.constant'
    _description = 'Rec Name Constant'
    _rec_name = REC_NAME

    title = fields.Char()


REC_NAME = 'missing_constant_title'


class RecNameId(models.Model):
    _name = 'rec_name_check.id'
    _description = 'Rec Name Id'
    _rec_name = 'id'


class RecNameEmpty(models.Model):
    _name = 'rec_name_check.empty'
    _description = 'Rec Name Empty'
    _rec_name = ''


class RecNameUnknownBase(make_base(), models.Model):
    _name = 'rec_name_check.unknown_base'
    _description = 'Rec Name Unknown Base'
    _rec_name = 'field_of_unknown_base'
    _order = 'order_of_unknown_base'
