from typing import overload

from odoo import fields, models


class MemberMixin(models.AbstractModel):
    _name = 'xml_lsp.member.mixin'
    _description = 'Member mixin'

    stage = fields.Char()

    def act_stage(self, other):
        return self.stage and other.act_stage


class Member(models.Model):
    _name = 'xml_lsp.member'
    _description = 'Member'
    _inherit = ['xml_lsp.member.mixin']

    def use_stage(self):
        return self.stage


class MemberExtension(models.Model):
    _inherit = 'xml_lsp.member'

    stage = fields.Char(required=True)

    def act_stage(self, other):
        return super().act_stage(other)


class member(models.Model):
    _name = 'xml_lsp.other.member'
    _description = 'A class named as a word of its model'

    stage = fields.Char()

    def use_class(self):
        return isinstance(self, member) and self.env['xml_lsp.other.member'].search([])


class PartnerOverride(models.Model):
    _inherit = 'res.partner'

    name = fields.Char()
    member_note = fields.Char(related='name')

    def write(self, vals):
        return super().write(vals)


class Shape:
    def area_of(self):
        return self.area_of


class Square(Shape):
    def area_of(self):
        return super().area_of()


class NoShape:
    def area_of(self):
        return 1


class Tank:
    @property
    def level(self):
        return 1

    @level.setter
    def level(self, value):
        self.fill(value)

    @level.deleter
    def level(self):
        self.fill(0)

    @overload
    def fill(self, value: int) -> int: ...

    @overload
    def fill(self, value: str) -> str: ...

    def fill(self, value):
        return value


class BigTank(Tank):
    @property
    def level(self):
        return super().level

    def fill(self, value):
        return super().fill(value)


@overload
def depth_of(value: int) -> int: ...


@overload
def depth_of(value: str) -> str: ...


def depth_of(value):
    return depth_of(value)


def width_of(value):
    return width_of(value)


def fill(value):
    return value
