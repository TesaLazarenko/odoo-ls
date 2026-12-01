# `X | None` with X from TYPE_CHECKING, with and without the future import (see future_mod.py).
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .helpers import Item


def u_tc(x) -> Item | None:  # 8: no future import (TypeError-free: Item is a class at type-check time)
    return x


def probes(i):
    u_tc(i).need()  # 13
    "abc".need()  # 14: attribute of str not found?
    "abc".zfill()  # 15: str.zfill takes 1 argument
