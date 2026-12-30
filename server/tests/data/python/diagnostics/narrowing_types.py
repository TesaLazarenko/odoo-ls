from .nowhere import Unknown # OLS02001
from .except_errors import ERRORS, MyError


class Base:
    def process(self): ...


class Sub(Base):
    def process(self, value): ...


class Other(Base):
    def process(self, value): ...


SUBTYPES = (Sub,)


# a type that is not known for sure: nothing is known of the value checked
def tuple_constant(x: Base):
    if isinstance(x, SUBTYPES):
        x.process(1)
        x.process()
    x.process()


def tuple_constant_untyped(x):
    if isinstance(x, SUBTYPES):
        x.count()
    x.count()


def with_an_unresolved_type(x: Base):
    if isinstance(x, (Sub, Unknown)):
        x.process(1)
        x.process()
    x.process()


def unresolved_type(x: Base):
    if isinstance(x, Unknown):
        x.process(1)
    x.process()


# an undefined name changes nothing; classes narrow
def undefined_type(x: Base):
    if isinstance(x, Undefined):  # OLS01018
        x.process(1)  # OLS01007


def classes(x: Base):
    if isinstance(x, (Sub, Other)):
        x.process()  # OLS01007
    if isinstance(x, Sub):
        x.process()  # OLS01007


def excluding_the_known(a):
    x = Sub() if a else Base()
    if not isinstance(x, (Sub, Unknown)):
        x.process()


class Left:
    def go(self, a): ...


class Right:
    def go(self, a): ...


class Rest:
    def go(self): ...


# `not isinstance(x, one_of_two)` excludes neither of them for sure
def excluded(a, b, flag):
    x = Left() if a else Right() if b else Rest()
    one_of_two = Left if flag else Right
    if not isinstance(x, one_of_two):
        x.go(1) # OLS01009


# the name of `except E as e`, also when `E` is imported
LocalError = MyError


def imported_exception():
    try:
        pass
    except MyError as e:
        e.explain() # OLS01007


def exceptions_in_a_constant():
    try:
        pass
    except ERRORS as e:
        e.count()
        e.explain()


def aliased_exception():
    try:
        pass
    except LocalError as e:
        e.explain()


def undefined_exception():
    try:
        pass
    except (MyError, Undefined) as e:  # OLS01018
        e.explain()


MyErr = ValueError


def aliased_builtin():
    try:
        pass
    except MyErr as e:
        e.explain()


# each check of an attribute follows the two ways out of the one before: they are resolved once each
class First:
    def __init__(self):
        self.checked = First()

    def need(self, a): ...

    def many_checks(self):
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        if isinstance(self.checked, First):
            pass
        self.checked.need() # OLS01007


# a plain `for` over awaitables gives the awaitables
from typing import Awaitable


def waiting() -> list[Awaitable[First]]: ...


def not_awaited():
    for item in waiting():
        item.need()  # OLS01013


# keyword-only parameters are typed by their annotations, or by their defaults
def keyword_only(*, first: First, second=First()):
    first.need() # OLS01007
    second.need() # OLS01007
    first.need(1)


class Holder:
    def method(self, *, first: First):
        first.need() # OLS01007


# whether a value may be of any type: each variable is looked at once, however many names lead to it
def many_ways(c):
    x0 = 1
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x1 = x0
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x2 = x1
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x3 = x2
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x4 = x3
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x5 = x4
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x6 = x5
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x7 = x6
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    if c:
        x8 = x7
    return x8 + 1
