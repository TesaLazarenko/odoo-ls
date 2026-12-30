# Errors of Python itself, asserted by tests/diagnostics/python_types.rs: one case per statement, found by its line,
# which must stay unique and ASCII-only.
import json
from datetime import date

from odoo import fields, models


class Shelf:
    def __init__(self) -> None:
        self.size = 1

    def label(self) -> str:
        return "shelf"


class Base:
    pass


class Derived(Base):
    extra = 1


def takes_int(value: int) -> int:
    return value


def takes_float(value: float) -> float:
    return value


def gives_wrong() -> int:
    return "wrong"


def gives_right() -> int:
    return 5


def base() -> Base:
    return Derived()


class PythonTypes(models.Model):
    _name = "module_for_diagnostics.python_types"
    _description = "Types of Python"

    name = fields.Char()
    count = fields.Integer()
    day = fields.Date()
    data = fields.Binary()

    def attributes(self, given):
        "abc".upper()
        "abc".uper()
        self.name.strip()
        self.name.stripp()
        self.count.strip()
        Shelf().label()
        Shelf().lable()
        given.anything()
        base().extra
        type(self).anything
        self.data.anything
        json.dumps({})
        json.dmups({})

    def operators(self, given):
        "a" + "b"
        "a" + 5
        5 + given
        self.name + self.count
        self.count + 1.5
        -self.name
        5 in self.count
        self.day < 5

    def items(self):
        row = (1, 2)
        row[1]
        row[2]
        self.count[0]
        self.name[0]
        self.count()

    def arguments(self, given):
        takes_int(5)
        takes_int("x")
        takes_int(given)
        takes_int(None)
        takes_float(5)
        takes_float("y")

    def changed(self, flag):
        value = "text"
        if flag:
            value = 5
        value.upper()
        value + 5

    def loops(self):
        for item in self.count:
            print(item)
        for item in self.name:
            print(item)

    def is_date(self, other: date) -> bool:
        return other == self.day
