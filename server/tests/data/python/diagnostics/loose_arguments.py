import functools
from collections import OrderedDict
from contextlib import asynccontextmanager
from typing import Any, AsyncIterator, Callable


def to_int(f) -> Callable[..., int]:
    ...


@to_int
def one(a, b):
    ...


one(1, 2, 3, 4)
one().bit_length()
one().bit_length(1)  # OLS01007


def to_fixed(f) -> Callable[[int], OrderedDict]:
    ...


@to_fixed
def two(a, b):
    ...


two(1)
two(1, 2)  # OLS01007
two(1).move_to_end()  # OLS01007


class Box:
    def __init__(self, f):
        self.f = f

    def __call__(self, x) -> OrderedDict:
        return OrderedDict()

    def extra(self):
        return 1


@Box
def three(a, b):
    ...


three(1)
three(1, 2)  # OLS01007
three(1).move_to_end()  # OLS01007
three.extra()
three.f


class A:
    @functools.lru_cache(maxsize=None)
    def m(self, x) -> OrderedDict:
        return OrderedDict()

    @functools.cache
    def n(self, x) -> OrderedDict:
        return OrderedDict()

    @functools.lru_cache
    def o(self, x) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.m(1)
        self.m(1).move_to_end()  # OLS01007
        self.m()  # OLS01007
        self.n(1)
        self.n(1).move_to_end()  # OLS01007
        self.o(1)
        self.o(1).move_to_end()  # OLS01007
        self.o()  # OLS01007
        self.m.cache_clear()


class Fmt:
    @functools.singledispatchmethod
    def show(self, arg) -> OrderedDict:
        return OrderedDict()

    @show.register
    def _(self, arg: int) -> OrderedDict:
        return OrderedDict()

    def use(self):
        self.show(1)
        self.show(1).move_to_end()  # OLS01007
        self.show()  # OLS01007


def alias_annotated(func: Callable[..., Any]):
    g = func
    return g


@alias_annotated
def aliased(a, b) -> OrderedDict:
    return OrderedDict()


aliased(1, 2)
aliased(1)  # OLS01007
aliased(1, 2).move_to_end()  # OLS01007


@asynccontextmanager
async def amanaged(x) -> AsyncIterator[OrderedDict]:
    yield OrderedDict()


async def ause():
    async with amanaged(1) as h:
        h.move_to_end()  # OLS01007
    async with amanaged():  # OLS01007
        pass
