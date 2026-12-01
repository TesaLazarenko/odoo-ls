from typing import Self

from .p_limits import Item


class Plain:
    def ping(self, a): ...
    def as_list(self) -> list[Self]: ...
    def by_name(self) -> dict[str, Self]: ...
    def me(self) -> Self: ...


class Sub(Plain):
    pass


def probe(p: Plain, s: Sub):
    p.as_list()[0].ping()
    p.by_name()['x'].ping()
    s.as_list()[0].ping()
    p.me().ping()
    s.me().ping()
