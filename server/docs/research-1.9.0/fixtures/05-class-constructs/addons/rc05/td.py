from typing import TypedDict
from typing_extensions import NotRequired, Required
from .probe import Probe


class Movie(TypedDict, total=False):
    title: Required[str]
    probe: Probe
    year: NotRequired[int]


mv: Movie = {"title": "x", "probe": Probe()}
mv["probe"].m(1)                               # probe key type
mv.get("probe").m(1)                           # probe .get
mv2 = Movie(title="x", probe=Probe())          # TypedDict call
mv2["probe"].m(1)
mv.keys()
mv.items()


class Sub(Movie):
    extra: int


s: Sub = {"title": "a", "extra": 1}
s["probe"].m(1)                                # probe inherited key

Fn = TypedDict("Fn", {"p": Probe})
fn: Fn = {"p": Probe()}
fn["p"].m(1)                                   # probe functional TypedDict


def use(m: Movie):
    return m["probe"].m(1)                     # probe through a parameter
