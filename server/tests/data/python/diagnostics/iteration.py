from typing import AsyncIterator

class Item:
    def need(self, a): ...


def items() -> list[Item]: ...
def mapping() -> dict[str, Item]: ...
def pair() -> tuple[int, Item]: ...
def pairs() -> list[tuple[str, Item]]: ...


def comprehensions():
    [x.need() for x in items()] # OLS01007
    {k: v.need() for k, v in mapping().items()} # OLS01007
    list(y.need() for y in items()) # OLS01007
    [x.need(1) for x in items()]
    [z.need() for w in [items()] for z in w]


def unpacking(param: tuple[int, Item]):
    a, b = pair()
    b.need() # OLS01007
    c, d = param
    d.need() # OLS01007
    first, second = items()
    second.need() # OLS01007
    b.need(1)


def nested_for():
    for i, (k, x) in enumerate(pairs()):
        x.need() # OLS01007
    for k2, x2 in pairs():
        x2.need() # OLS01007


# the members of an Enum are instances of the class, not their values
import enum


class Kind(enum.Enum):
    A = "a"
    B = "b"
    _ignore_ = ["C"]

    def count(self):
        return 1

    def describe(self, x): ...


Kind.A.count()
Kind.A.describe() # OLS01007


# a function with `yield` gives a generator: its items are what it yields, `return x` is not its result
from contextlib import contextmanager


def gen(n):
    yield Item()
    return Item()


@contextmanager
def managed():
    yield Item()


def generators():
    gen(1).need(1, 2, 3)
    for item in gen(0):
        item.need() # OLS01007
    with managed() as res:
        res.need() # OLS01007


# the parameter of a lambda given as a key or a predicate: an item of the iterable
def lambdas():
    sorted(items(), key=lambda x: x.need()) # OLS01007
    max(items(), key=lambda x: x.need(1))
    list(filter(lambda y: y.need(), items())) # OLS01007


# `Self` in type arguments is the class of the receiver
from typing import Self


class Node:
    def children(self) -> list[Self]: ...
    def by_name(self) -> dict[str, Self]: ...
    def ping(self, a): ...


class Leaf(Node):
    def ping(self, a, b): ...


Node().children()[0].ping() # OLS01007
Leaf().children()[0].ping(1) # OLS01007
Node().by_name()["x"].ping() # OLS01007
Leaf().children()[0].ping(1, 2)


class AsyncItems:
    async def __aiter__(self):
        yield Item()


async def async_items():
    yield Item()


async def async_typed() -> AsyncIterator[Item]: ...


async def async_for():
    async for a in async_items():
        a.need() # OLS01007
        a.need(1)
    async for b in AsyncItems():
        b.need() # OLS01007
    [c.need() async for c in async_items()] # OLS01007
    async for d in async_typed():
        d.need() # OLS01007
        d.need(1)
