from typing import TypeVar

T = TypeVar("T")


class Item:
    def ping(self, a): ...


def pair() -> tuple[int, Item]: ...
def same_pair() -> tuple[Item, Item]: ...
def var_tuple() -> tuple[Item, ...]: ...


def looped():
    for x in pair():
        x.ping()  # OLS01007
    for y in same_pair():
        y.ping()  # OLS01007


def indexed(i: int):
    pair()[i].ping()  # OLS01007
    same_pair()[i].ping()  # OLS01007


def ident(value: T) -> T: ...


def starred():
    args = (Item(),)
    ident(*args).ping()  # OLS01007
    ident(*(Item(),)).ping()  # OLS01007
