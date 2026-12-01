import collections
from collections import namedtuple
from typing import NamedTuple
from .probe import Probe


class Pair(NamedTuple):
    a: int
    b: Probe

    def total(self):
        return self.a


pr = Pair(1, Probe())
pr.b.m(1)                           # probe field
pr[1].m(1)                          # probe index
pr._replace(a=2).b.m(1)             # probe _replace -> Pair
pr._asdict()["a"]
Pair._fields
Pair._make([1, Probe()]).b.m(1)     # probe _make
a, b = pr
b.m(1)                              # probe unpack
pr.total(1)                         # probe own method -> OLS01007 expected

Coord = namedtuple("Coord", "x y")
co = Coord(1, 2)
co.x
co._replace(x=3)
Coord._fields
Coord2 = collections.namedtuple("Coord2", ["x", "y"], defaults=[0])
Coord2(1).y


class Sub(Coord):                   # class over a functional namedtuple
    def norm(self):
        return self.x + self.y


Sub(1, 2).norm()
Sub(1, 2).norm(1)                   # probe own method -> OLS01007 expected

Fn = NamedTuple("Fn", [("p", Probe)])
Fn(Probe()).p.m(1)                  # probe functional NamedTuple
