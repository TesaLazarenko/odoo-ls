# Errors that the text of a file tells, asserted by tests/diagnostics/source_errors.rs: one case per statement, found
# by its line, which must stay unique and ASCII-only.
import os
from abc import ABC, abstractmethod
from typing import Final

from odoo import _


def names(flag, values):
    print(flag, __name__, os)
    print(not_defined_anywhere)
    try:
        print(maybe_of_python_2)
    except NameError:
        pass
    print([inner for inner in values])
    print(types)
    print(late)
    late = 1
    for value in values:
        if flag:
            print(previous)
        previous = value
    return defined_below()


def defined_below():
    return 1
    print("never")


def nothing():
    return
    yield


class Twice:
    def lost(self):
        return 1

    def kept(self):
        return 2

    def lost(self):  # noqa: E301
        return 3

    kept = property(kept)


def statements(name):
    assert (name, "message")
    assert name, "message"
    one, two = 1, 2, 3
    first, *rest = 1, 2, 3
    print("%s %s" % (name,))
    print("%s %s" % (name, one))
    print(_("%s and %s") % (name,))
    print("%(a)s" % {"b": 1})
    print("{} {}".format(name))
    print("{0} {0} {{}}".format(name))
    print("{key}".format(other=two))
    if name:
        raise "text"
    return first, rest


LIMIT: Final = 5
LIMIT = 6


async def work():
    return 1


async def awaits():
    await work()
    work()
    task = work()
    return task


def check():
    return True


def conditions(value):
    if check():
        pass
    if check and value:
        pass
    return 1 if value else 2


def some_paths(flag) -> int:
    if flag:
        return 1


def all_paths(flag) -> int:
    if flag:
        return 1
    raise ValueError(flag)


def none_too(flag) -> int | None:
    if flag:
        return 1


class Shape(ABC):
    @abstractmethod
    def area(self): ...


class Square(Shape):
    def area(self):
        return 1


def shapes():
    Square()
    Shape()
