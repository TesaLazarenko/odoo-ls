# Functions called in setattr_fields.py with a class.
from odoo import fields


def add_one(cls, name):
    field = fields.Char()
    setattr(cls, name, field)
    field.__set_name__(cls, name)


def add_nothing(cls, name):
    return cls, name
