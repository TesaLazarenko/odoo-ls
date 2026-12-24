# Types of expressions known only in part, and names of branches that leave, asserted by tests/diagnostics/sure_types.rs:
# the expected diagnostics are in the comment of their line.
import contextlib
import enum
import sys
from typing import Callable, Generic, Iterator, Protocol, Self, TypeVar  # noqa: F401
from unittest import TestCase

T = TypeVar("T")


class Item:
    def one(self, a): ...
    def b(self): ...
    def count(self, a, b, c): ...
    def get(self, a, b, c): ...


class Other:
    def one(self, a, b): ...


def items() -> list[Item]: ...
def others() -> list[Other]: ...


# the target of a comprehension in an operand, a conditional expression, a nested comprehension
def comprehensions(x: Item, others: list[Other], flags: list[int]):
    [x and x.one(1, 2) for x in others]
    [x and x.one(1) for x in others]  # OLS01007
    {x: x.one(1, 2) if x else 0 for x in others}
    {x: x.one(1) if x else 0 for x in others}  # OLS01007
    {x: x.one(1, 2) if x else x.one(1) for x in others}  # OLS01007
    any(x is None or x.one(1, 2) for x in others)
    sum(x.one(1, 2) or 0 for x in others)
    [(x or None).one(1, 2) for x in others]
    [[x.one(1, 2) for y in flags] for x in others]
    [[x.one(1) for y in flags] for x in others]  # OLS01007
    [f"{x.one(1, 2) if x else ''}" for x in others]
    [x.one(1, 2) for x in others if x and x.one(1, 2)]
    [x.one(1, 2) for x in others if x and x.one(1)]  # OLS01007
    [y.one(1, 2) for x in others for y in [x] if y and x.one(1, 2)]
    [x for x in [x.one(1)]]
    [x for x in [x.one(1, 2)]]  # OLS01007
    [x.one(1, 2) and (lambda: x.one(1, 2)) for x in others]
    x.one(1)


# a generator with a `yield` of unknown type
def mixed(unknown):
    for value in unknown:
        yield value
    yield Item()


def known():
    yield Item()
    yield Item()


def from_both(unknown):
    yield from unknown
    yield Item()


def generators(unknown):
    for value in mixed(unknown):
        value.one(1, 2)
    next(mixed(unknown)).one(1, 2)
    for value in known():
        value.one(1, 2)  # OLS01007
    for value in from_both(unknown):
        value.one(1, 2)


# the type variable of a protocol is an item only when its `__iter__` says so
class IntsOf(Protocol[T]):
    def __iter__(self) -> Iterator[int]: ...
    def get(self) -> T: ...


class ItemsOf(Protocol[T]):
    def __iter__(self) -> Iterator[T]: ...


class Both:
    def __iter__(self) -> Iterator[Item]: ...
    def get(self) -> Other: ...


def get_of(x: IntsOf[T]) -> T: ...
def item_of(x: ItemsOf[T]) -> T: ...


get_of(Both()).one(1, 2)
item_of(Both()).one(1)
item_of(Both()).one(1, 2)  # OLS01007


# a class implements a protocol with all its members, inherited and data ones too
class HasA(Protocol):
    def a(self): ...


class HasAB(HasA, Protocol):
    def b(self): ...


class HasName(Protocol):
    name: str
    def b(self): ...


class HasB(Protocol):
    def b(self): ...


class Full:
    name: str
    def a(self): ...
    def b(self): ...
    def one(self, a, b, c): ...


def protocol_inherited(x: Item | Other):
    if isinstance(x, HasAB):
        return
    x.one(1)


def protocol_data(x: Item | Other):
    if isinstance(x, HasName):
        return
    x.one(1)


def protocol_own(x: Item | Other):
    if isinstance(x, HasB):
        return
    x.one(1, 2)
    x.one(1)  # OLS01007


def protocol_full(x: Full | Other):
    if isinstance(x, HasAB):
        return
    x.one(1, 2)
    if isinstance(x, HasName):
        return
    x.one(1)  # OLS01007


# `Self` in the type of an attribute
class Node:
    children: list[Self]
    by_name: dict[str, Self]
    parent: Self
    def two(self, a): ...
    def iterate(self):
        for k in self.children:
            k.two(1)


class SubNode(Node):
    def two(self, a, b): ...


for child in SubNode().children:
    child.two(1, 2)
    child.two(1)  # OLS01007
SubNode().children[0].two(1, 2)
SubNode().by_name["x"].two(1, 2)
SubNode().by_name["x"].two(1)  # OLS01007
SubNode().parent.two(1, 2)
Node().children[0].two(1)
Node().children[0].two(1, 2)  # OLS01007


# the index of a `range` is an `int`
def indexes(node: Node):
    for i in range(3):
        node.children[i].two(1)
        node.children[i].two(1, 2)  # OLS01007


# the parameter of a lambda
def lambdas(la: list[Item], lb: list[Item], unknown):
    max(la, lb, key=lambda l: l.count(1))
    min(la, lb, key=lambda l: l.count(1))
    max(la, key=lambda l: l.one(1))
    max(la, key=lambda l: l.one(1, 2))  # OLS01007
    max(*la, key=lambda l: l.count(1))
    map(lambda *a: a.count(1), la)
    sorted(la, key=lambda *a: a.count(1))
    sorted(la, key=lambda **a: a.get(1))
    map(lambda l, o: o.one(1, 2), la, others())
    list(map(lambda l: l.one(1, 2), la))  # OLS01007
    list(filter(lambda l: l.one(1, 2), la))  # OLS01007


def local_map(la: list[Item]):
    def map(f, x): ...
    map(lambda l: l.count(1), la)


def named_sorted(sorted, la: list[Item]):
    sorted(la, key=lambda l: l.count(1))


# enums
class Color(enum.Enum):
    RED = "red"
    C = [1, 2]
    n = C.count(1)
    ALL = RED.split(",")
    _x = 1
    fn = enum.nonmember(Item())
    _ignore_ = []

    def count(self): ...
    def split(self): ...
    def one(self, a, b, c): ...


Color.RED.one(1, 2, 3)
Color.RED.one(1)  # OLS01007
Color._x.one(1, 2, 3)
Color.fn.one(1)
Color["RED"].one(1, 2, 3)
Color["RED"].one(1)  # OLS01007


# the names of a branch that leaves, in a closure
x = Other()


def closures(flags):
    while True:
        if flags:
            break
        x = Item()
        callback = lambda: x.one(1)
        callback()
    for flag in flags:
        if flag:
            x = Item()

            def inner():
                return x.one(1)
            inner()
            sys.exit()


def global_in_closure():
    callback = lambda: x.one(1, 2)
    wrong = lambda: x.one(1)  # OLS01007
    return callback, wrong


def deleted_in_closure(flags):
    if flags:
        x = Item()
        callback = lambda: x.one(1)
        return callback
    x = Item()
    return lambda: x.one(1, 2)  # OLS01007


# control flow
def nested_else(c, flags):
    x = Other()
    if c:
        while True:
            x = Item()
            for flag in flags:
                pass
            else:
                break
    else:
        return
    x.one(1)


def through_finally():
    x = Other()
    while True:
        try:
            break
        except KeyError:
            pass
        finally:
            x = Item()
    x.one(1)


def suppressed(c):
    x = Other()
    if c:
        with contextlib.suppress(KeyError):
            x = Item()
            raise KeyError
    x.one(1)  # OLS01009


class Failing:
    def fail(self, *args): ...

    def use(self, c):
        x = Other()
        if c:
            x = Item()
            self.fail()
        x.one(1)  # OLS01009


class FailingTest(TestCase):
    def use(self, c):
        x = Other()
        if c:
            x = Item()
            self.fail()
        x.one(1, 2)
        x.one(1)  # OLS01007


# a class binds the type variable of a protocol when it has all its members: attributes, and those of the protocols
# it inherits
class HasKeys(Protocol):
    def keys(self): ...


class Getter(HasKeys, Protocol[T]):
    def __getitem__(self, index) -> T: ...


class NamedGetter(Protocol[T]):
    name: str

    def __getitem__(self, index) -> T: ...


class OnlyGet:
    def __getitem__(self, index) -> Item: ...


class KeysGet(OnlyGet):
    def keys(self): ...


class NameGet(OnlyGet):
    def __init__(self):
        self.name = "x"


def of_getter(value: Getter[T]) -> T: ...
def of_named(value: NamedGetter[T]) -> T: ...


of_getter(OnlyGet()).one()
of_getter(KeysGet()).one() # OLS01007
of_named(OnlyGet()).one()
of_named(NameGet()).one() # OLS01007


# an attribute gives what a property of a protocol reads, `Callable` a method, `None` an attribute that may be it
class NameProperty(Protocol[T]):
    @property
    def name(self) -> str: ...

    def __getitem__(self, index) -> T: ...


class AttributeName(OnlyGet):
    name: str = "x"


class ParentGetter(Protocol[T]):
    parent: "Item | None"

    def __getitem__(self, index) -> T: ...


class NoParent(OnlyGet):
    parent = None


class CallableKeys(OnlyGet):
    keys: Callable


def of_property(value: NameProperty[T]) -> T: ...
def of_parent(value: ParentGetter[T]) -> T: ...


of_property(OnlyGet()).one()
of_property(AttributeName()).one() # OLS01007
of_property(NameGet()).one() # OLS01007
of_parent(OnlyGet()).one()
of_parent(NoParent()).one() # OLS01007
of_getter(CallableKeys()).one() # OLS01007
