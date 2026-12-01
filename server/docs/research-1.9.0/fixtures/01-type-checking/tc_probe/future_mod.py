from __future__ import annotations

from typing import TYPE_CHECKING, Optional

if TYPE_CHECKING:
    from .helpers import Item


def f_unquoted(x: Item) -> Item:  # 9
    return x


def f_quoted(x) -> "Item":  # 13
    return x


def f_optional(x) -> Optional[Item]:  # 17
    return x


def f_union(x) -> Item | None:  # 21
    return x


def f_later(x) -> Later:  # 25: a class defined below, fine with the future import
    return x


class Later:
    def need(self, a):
        return a


def probes(i):
    f_unquoted(i).need()  # 35
    f_quoted(i).need()  # 36
    f_optional(i).need()  # 37
    f_union(i).need()  # 38
    f_later(i).need()  # 39


class SelfRef:
    def need(self, a):
        return a

    def me(self) -> SelfRef:  # 46: the class itself, unquoted (fine with the future import)
        return self


def probe_self(s: SelfRef):
    s.me().need()  # 51
