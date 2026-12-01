# Controls: the same probes with names imported at run time.
from typing import Optional, cast

from .helpers import Item


def c_plain(x) -> Item:  # 7
    return x


def c_union(x) -> Item | None:  # 11
    return x


def c_str(x) -> str:  # 15
    return x


def probes(i, s: str):
    c_plain(i).need()  # 20: control, type known
    c_union(i).need()  # 21: Item | None, no TYPE_CHECKING
    c_str(i).upper(1)  # 22: str.upper takes no argument
    s.upper(1)  # 23
    "abc".upper(1)  # 24
    cast(Item, i).need()  # 25: typing.cast with a run-time name
    cast("Item", i).need()  # 26: typing.cast with a string
