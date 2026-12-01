# Probe: x.ping() -> OLS01007 when the type of x is known as Item.
from typing import Any, Callable, Iterable, Iterator, Optional, Protocol, TypeVar, Union

T = TypeVar("T")


class Item:
    def ping(self, a): ...


class Other:
    def ping(self, a, b): ...


def any_union() -> Union[Item, Any]: ...
def item_or_none() -> Item | None: ...
def pair() -> tuple[int, Item]: ...
def same_pair() -> tuple[Item, Item]: ...
def var_tuple() -> tuple[Item, ...]: ...


def u1():
    any_union().ping()          # open union: silent (documented)
    item_or_none().ping()       # Item | None: KNOWN?


def t1(i: int):
    for x in pair():            # 30
        x.ping()                # iterated mixed tuple: unknown (documented)
    pair()[i].ping()            # non-literal index: unknown (documented)
    for y in same_pair():
        y.ping()                # iterated homogeneous tuple[Item, Item]: KNOWN?
    same_pair()[i].ping()       # KNOWN?
    for z in var_tuple():
        z.ping()                # tuple[Item, ...]: KNOWN?
    a, b = pair()
    b.ping()                    # KNOWN (documented)
    pair()[1].ping()            # KNOWN (documented)


def ident(x: T) -> T: ...
def first(xs: Iterable[T]) -> T: ...


def a1():
    args = (Item(),)
    ident(*args).ping()         # *args: unknown (documented)
    kw = {"x": Item()}
    ident(**kw).ping()          # **kwargs: unknown (documented)
    ident(Item()).ping()        # KNOWN


class MyIter:
    def __iter__(self) -> Iterator[Item]: ...


class MyNext:
    def __next__(self) -> Item: ...
    def __iter__(self): return self


def p1():
    first(MyIter()).ping()      # structural Iterable: unknown (documented)
    for m in MyIter():
        m.ping()                # for loop on __iter__ -> Iterator[Item]: KNOWN?
    next(MyNext()).ping()       # SupportsNext: KNOWN (documented)


class Holder:
    cb: Callable[[int], Item]

    def run(self):
        self.cb()               # attribute Callable: not checked (documented) -- arity
        self.cb(1).ping()       # result of Callable attribute: KNOWN?


def c1(cb: Callable[[int], Item]):
    cb()                        # parameter Callable: OLS01007 (documented)
    cb(1).ping()                # KNOWN?
