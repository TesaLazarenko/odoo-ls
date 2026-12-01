from typing import overload

from .p_limits import Item


@overload
def two(a: int) -> Item: ...
@overload
def two(a: str) -> Item: ...
def two(a): ...


def f():
    two(1, 2, 3)                        # fits no overload: real TypeError
    two().ping()
    two(1).ping()                       # both overloads give Item
