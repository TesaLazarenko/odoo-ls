# the names of Python: what gives, imports and reads each
from __future__ import annotations

import sys
from dataclasses import dataclass, replace
from typing import Any, NamedTuple

from odoo import api, fields, models

from .name_package import NameAlias, name_alias_function
from . import name_package
from .name_stars import *


class NameModel(models.Model):
    _name = 'xml_lsp.name'
    _description = 'Name'

    def name_method(self, name_param=1):
        return name_param

    def use_names(self, other: NameModel, unknown: Any):
        star_name = 1
        unknown.name_method = star_name
        self.name_method(name_param=2)
        other.name_method(name_param=star_function(star_arg=3))
        return NameAlias().thing(), name_alias_function(name_arg=1), name_package.NameThing, star_text

    @api.depends_context(*(['lang'] if star_text else ['uid'] or ['lang']))
    def use_in_decorated(self, name_default=star_text or star_text):
        return self.name_method(name_param=name_default)


class NameExtension(models.Model):
    _inherit = 'xml_lsp.name'

    def name_method(self, name_param=1):
        return super().name_method(name_param=name_param)


class NameBase:
    STATIC_NAME = 1

    def __init__(self, name_size):
        self.name_size = name_size
        self.name_inner = None

    @classmethod
    def build(cls, name_size):
        return cls(name_size=name_size)

    def over(self, name_over=None):
        return name_over

    @property
    def name_prop(self):
        return self.name_inner


class NameChild(NameBase):
    STATIC_NAME = STATIC_NAME = 2

    def over(self, name_over=None):
        return super().over(name_over=name_over)


class NameOuter:
    NAMES = ['a']
    NAMES_LEN = [len(NAMES) for _ in NAMES]
    OTHER = NAMES = NAMES + ['b']


@dataclass
class NameData:
    name_field: int = 0


class NameTuple(NamedTuple):
    name_item: int


def use_classes(base: NameBase, data: NameData):
    NameChild(name_size=1).over(name_over=2)
    base.over(name_over=3)
    replace(NameData(name_field=1), name_field=2)
    NameTuple(name_item=1)._replace(name_item=2)
    match base:
        case NameBase(name_inner=1, name_prop=2, STATIC_NAME=3):
            return data.name_field
    match data:
        case NameData(name_field=1):
            return 1


def unread(unread_arg):
    return unread_arg


if sys.platform == 'no_platform':
    class NameUnread:
        def unread(self, unread_arg):
            return unread_arg
