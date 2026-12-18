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
    [z.need() for w in [items()] for z in w] # OLS01007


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


# every name of a target is typed, the plain ones next to nested tuples too
def nested_pairs() -> list[tuple[Item, tuple[Item, Item]]]: ...
def triples() -> list[tuple[Item, tuple[str, Item], Item]]: ...


def nested_targets():
    for i, (k, x) in nested_pairs():
        i.need() # OLS01007
        k.need() # OLS01007
    for _, (s, y), z in triples():
        z.need() # OLS01007
        y.need() # OLS01007
        s.need()
    for [m, n] in pairs():
        n.need() # OLS01007
    [q.need() for [p, q] in pairs()] # OLS01007


# the targets of a literal are the elements of its elements, also of one that is no literal
def literal_unpacking(pair: tuple[str, Item]):
    for a, b in [pair, pair]:
        b.need() # OLS01007
        a.need()
    for c, d in [(1, Item()), (2, pair)]:
        d.need() # OLS01007


# a `*name` target binds its name, with nothing known: the outer function of that name is not meant
def first(required): ...
def second(required): ...
def third(required): ...
def fourth(required): ...


def starred_for(rows):
    for first, *second in rows:
        second()
    for _, (third, *fourth) in rows:
        fourth()
    for i, (k, *third) in rows:
        third()


def starred_assignment(rows):
    first, *second = rows
    second()


def starred_literal():
    first, *second = 1, 2, 3
    second()


def starred_literal_of_same_length():
    first, *second = 1, 2
    first.need()
    second()


def starred_empty():
    *first, = []
    first()


def starred_nested():
    (first, (second, *third)) = (1, (2, 3, 4))
    third()
    second.need()


def starred_nested_value(rows):
    first, (second, *third) = 1, rows
    third()
    first, *(second, third) = rows
    third()


# an element that can't be linked to the targets says nothing of them (and is no reason to crash)
def uneven_elements(pair: tuple[Item, Item]):
    for a, *second in [(1, 2), (3, 4, 5)]:
        second()
    for c, d in [(1, 2), (3,)]:
        d.bit_length()
    for e, *third in [pair, pair]:
        third()


# an enum over `IntEnum`, `StrEnum` or `Flag`, an enum over another enum class (at any depth), and a member read by name
class Level(enum.IntEnum):
    LOW = 1
    HIGH = 2

    def describe(self, x): ...


class Text(enum.StrEnum):
    ONE = "one"

    def describe(self, x): ...


class Perm(enum.Flag):
    READ = enum.auto()

    def describe(self, x): ...


class Shape(enum.Enum):
    def describe(self, x): ...


class Round(Shape):
    CIRCLE = 1


class Rounder(Round):
    pass


Level.LOW.describe(1)
Level.LOW.describe() # OLS01007
Level["HIGH"].describe(1)
Level["HIGH"].describe() # OLS01007
Text.ONE.describe() # OLS01007
Text["ONE"].describe() # OLS01007
Perm.READ.describe() # OLS01007
Perm["READ"].describe() # OLS01007
Round.CIRCLE.describe(1)
Round.CIRCLE.describe() # OLS01007
Round["CIRCLE"].describe() # OLS01007
