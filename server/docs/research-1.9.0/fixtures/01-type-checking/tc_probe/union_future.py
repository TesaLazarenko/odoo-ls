from __future__ import annotations

from .helpers import Item


def u_rt(x) -> Item | None:  # 6: future import, run-time name
    return x


def probes(i):
    u_rt(i).need()  # 11
