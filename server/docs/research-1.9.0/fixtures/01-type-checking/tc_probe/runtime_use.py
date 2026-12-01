# Run-time uses of names that exist only under TYPE_CHECKING: NameError when executed.
import typing
from typing import TYPE_CHECKING, cast

if TYPE_CHECKING:
    from .helpers import Item
    from collections import OrderedDict as OD
else:
    Fallback = object

if TYPE_CHECKING:
    Fallback = dict


def at_run_time(x):
    a = Item()  # 16: NameError
    b = isinstance(x, OD)  # 17: NameError
    c = cast(Item, x)  # 18: NameError
    d = cast("Item", x)  # 19: fine
    e = Fallback()  # 20: fine (else branch)
    return a, b, c, d, e


def guarded(x):
    if TYPE_CHECKING:
        reveal = Item()  # 26: fine, never run
    return x


def local_annotation(x):
    y: Item = x  # 31: fine, a local annotation is not evaluated
    return y


class Klass:
    attr: Item  # 36: NameError at class creation (no future import, Python < 3.14)


def sig(x: Item) -> OD:  # 39: NameError at def time (no future import, Python < 3.14)
    return x


def lazy[C: OD](m: "C") -> "C":  # 43: fine, a PEP 695 bound is lazy
    return m


type Lazy = OD  # 47: fine, lazy
