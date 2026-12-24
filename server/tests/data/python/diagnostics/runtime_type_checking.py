# Run-time uses of names that exist only under TYPE_CHECKING: NameError when executed.
import typing  # noqa: F401
from typing import TYPE_CHECKING, Annotated, Callable, List, Optional, Union, cast

if TYPE_CHECKING:
    class Item:
        pass
    from collections import OrderedDict as OD
else:
    Fallback = object

if TYPE_CHECKING:
    Fallback = dict
    import collections as coll


def at_run_time(x):
    a = Item()  # OLS01012
    b = isinstance(x, OD)  # OLS01012
    c = cast(Item, x)  # OLS01012
    d = cast("Item", x)
    e = Fallback()
    return a, b, c, d, e


def guarded(x):
    if TYPE_CHECKING:
        reveal = Item()
    return x


def runtime_type_subscripts():
    a = Optional[Item]  # OLS01012
    b = List[Item]  # OLS01012
    c = Callable[[Item], None]  # OLS01012
    d = Annotated[Item, "meta"]  # OLS01012
    e = Union[Item, None]  # OLS01012
    return a, b, c, d, e


class C(list[Item]):  # OLS01012
    pass


def local_annotation(x):
    y: Item = x
    z: list[Item] = []
    return y, z


class Klass:
    attr: Item
    items: list[Item]


def sig(x: Item) -> OD:
    return x


def annotated_alias(x: coll.OrderedDict[str, Item]) -> list[list[Item]]:
    return []


def lazy[C: OD](m: "C") -> "C":
    return m


type Lazy = OD


Item += 1  # OLS01012
