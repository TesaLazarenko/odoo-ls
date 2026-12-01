from __future__ import annotations
from typing import TYPE_CHECKING

if TYPE_CHECKING:
    from .cyc_a import A


class B:
    def need(self, a):
        return a

    def to_a(self) -> A:
        ...


def probe_b(b: B):
    b.to_a().need()  # 17: OLS01007 expected (A known through a cycle)
