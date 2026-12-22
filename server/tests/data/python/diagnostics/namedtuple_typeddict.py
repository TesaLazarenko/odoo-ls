import collections
from collections import namedtuple
from typing import NamedTuple, TypedDict
from typing_extensions import NotRequired, Required


class Probe:
    def m(self):
        ...


class Pair(NamedTuple):
    a: int
    b: Probe

    def total(self):
        return self.a


pr = Pair(1, Probe())
pr.b.m(1)                              # OLS01007
pr[1].m(1)                             # OLS01007
pr._replace(a=2).b.m(1)                # OLS01007
pr._asdict()["a"]
Pair._fields
Pair._make([1, Probe()]).b.m(1)        # OLS01007
a, b = pr
b.m(1)                                 # OLS01007
pr.total(1)                            # OLS01007

Coord = namedtuple("Coord", "x y")
co = Coord(1, 2)
co.x
co._replace(x=3)
Coord._fields
Coord2 = collections.namedtuple("Coord2", ["x", "y"], defaults=[0])
Coord2(1).y


class Sub(Coord):
    def norm(self):
        return self.x + self.y


Sub(1, 2).norm()
Sub(1, 2).norm(1)                      # OLS01007

Fn = NamedTuple("Fn", [("p", Probe)])
Fn(Probe()).p.m(1)                     # OLS01007


class Movie(TypedDict, total=False):
    title: Required[str]
    probe: Probe
    year: NotRequired[int]


mv: Movie = {"title": "x", "probe": Probe()}
mv["probe"].m(1)                       # OLS01007
mv.get("probe").m(1)                   # OLS01007
mv2 = Movie(title="x", probe=Probe())
mv2["probe"].m(1)                      # OLS01007
mv.keys()
mv.items()


class SubMovie(Movie):
    extra: int


s: SubMovie = {"title": "a", "extra": 1}
s["probe"].m(1)                        # OLS01007

FnTd = TypedDict("FnTd", {"p": Probe})
fn: FnTd = {"p": Probe()}
fn["p"].m(1)                           # OLS01007


def use(m: Movie):
    return m["probe"].m(1)             # OLS01007
