# Classes of fields of a module, asserted by tests/diagnostics/field_classes.rs: one case per statement, found by its
# line, which must stay unique and ASCII-only.
from odoo import fields


class PackedJson(fields.Json):
    def __init__(self, string="", packing="plain", **kwargs):
        super().__init__(string=string, packing=packing, **kwargs)

    def __get__(self, record, owner=None):
        return super().__get__(record, owner)


class ShortChar(fields.Char):
    def __init__(self, string="", **kwargs):
        super().__init__(string, **kwargs)


class CountedInteger(fields.Integer):
    def __init__(self, *args, **kwargs):
        fields.Integer.__init__(self, *args, **kwargs)

    def shown():
        return ""

    def show(self):
        return self.shown()
