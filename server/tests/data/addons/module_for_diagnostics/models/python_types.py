# Errors of Python itself, asserted by tests/diagnostics/python_types.rs: one case per statement, found by its line,
# which must stay unique and ASCII-only.
import ast
import ctypes
import json
import logging
import os
import re
from dataclasses import dataclass
from datetime import date
from functools import cached_property
from numbers import Number
from typing import Literal, NamedTuple, TypeAlias, TypedDict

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


@dataclass
class Row:
    title: str
    size: int = 0

    @property
    def is_big(self) -> bool:
        return self.size > 9

    @cached_property
    def kept(self) -> int:
        return 1


class Spec(NamedTuple):
    quantity: fields.Float
    label: str


def pair() -> tuple[int, str]:
    return 1, "a"


def perhaps(flag) -> Shelf | None:
    return Shelf() if flag else None


def of_dataclasses(row_id, maker):
    Row("a", 1)
    Row(1)
    Row("a", size="b")
    Row("a", maker())
    Spec(5.0, "a")
    Row("a").size = 5
    Row("a").size = "five"
    Row("a").is_big = True
    Row("a").kept = 2
    one, two = pair()
    one, two, three = pair()
    range(row_id)
    range(5)
    range("5")
    int("5")
    perhaps(row_id).label()
    return one, two, three


class Line(TypedDict):
    label: str
    amount: int


class Reader:
    def read(self, amount: int, label: str) -> int:
        return amount


class OtherReader(Reader):
    def read(self, amount: str, label: str) -> int:
        return 1


class Amount:
    def __init__(self):
        self.__dict__.update({"value": 1})
        self.__dict__.pop("other", None)

    def __add__(self, other) -> Reader:
        return NotImplemented


def mode(value: Literal["a", "b"], other: Literal[1] | None = None) -> None: ...


def numbers() -> list[int]:
    return ["x"]


def more_numbers() -> list[int]:
    return [1, 2]


def values(row_id):
    line: Line = {"label": "x", "amount": 1}
    line["label"]
    line["labbel"]
    mode("a")
    mode("c")
    mode(row_id)
    re.sub("a", 5, "x")
    re.sub("a", "b", "x")
    re.sub("a", lambda match: "b", "x")
    ", ".join(["a", "b"])
    ", ".join(["a", 5])
    ", ".join([row_id])
    int([1])
    int(5.5)


try:
    from missing_library import Missing
except ImportError:
    Missing = None

Json: TypeAlias = "int | dict[str, int]"


class Wide:
    def keywords(self, *, amount: int, label: str): ...

    def rest(self, amount: int, *, label: str): ...

    def ignored(self, amount: int): ...


class Narrow(Wide):
    def keywords(self, *, label: str, amount: int): ...

    def rest(self, amount: int, *others: int, label: str): ...

    def ignored(self, amount: str): ...  # type: ignore[override]


def with_missing(value: Missing): ...


def with_json(value: list[Json]): ...


def of_either(line: Line | dict):
    return line["unknown_key"]


def ignored_list() -> list[int]:
    return ["ignored"]  # type: ignore


def reviewed():
    with_missing("text")
    os.stat("file").st_birthtime
    with_json([11])
    " ".join([3])  # type: ignore


def with_default(size: int = None, label: str | None = None): ...


class EmptyFields(models.Model):
    _name = "module_for_diagnostics.empty_fields"
    _description = "Fields that may be empty"

    note = fields.Char()
    title = fields.Char(required=True)
    label = fields.Char()

    def read_them(self, flag):
        self.note.upper()
        self.title.upper()
        self.note.lower() if self.note else ""
        if self.label:
            self.label.upper()
        for record in self.filtered("label"):
            record.label.lower()
        text = perhaps(flag)
        if text is not None:
            text.label()
        text.label()  # after the check


def narrowed_to_abstract(size: int):
    assert isinstance(size, Number)
    range(size)


def narrowed_in_try(either: str | int):
    try:
        assert isinstance(either, int)
    except AssertionError:
        either + "in the handler"


def narrowed_after_closure(either: str | int):
    render = lambda: either + "in a closure"
    if isinstance(either, str):
        return render()
    assert isinstance(either, int)


def not_reported(tree: ast.AST, groups):
    for item in reversed(list(groups)):
        item.title
    ctypes.c_int16.from_address(1)
    logging.RUNBOT
    logging.warnig("a")
    Shelf().labl()  # type: ignore
    names = [node.id for node in ast.walk(tree) if isinstance(node, ast.Name)]
    others = [node.idd for node in ast.walk(tree)]
    return names, others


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


class PythonTypesOverride(models.Model):
    _inherit = "module_for_diagnostics.python_types"

    def attributes(self, given, more):
        self.browse("5")
        return super().attributes(given)

    def operators(self, given, more=None):
        self.browse(5)
        return super().operators(given)
