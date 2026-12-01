from __future__ import annotations
import typing

if typing.TYPE_CHECKING:
    from .cyc_b import B


class A:
    def need(self, a):
        return a

    def to_b(self) -> B:
        ...

    def to_b_quoted(self) -> "B":
        ...


def probe_a(a: A):
    a.to_b().need()  # 20: OLS01007 expected (B known through a cycle)
    a.to_b_quoted().need()  # 21: OLS01007 expected
