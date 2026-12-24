import dataclasses  # noqa: F401
from dataclasses import dataclass, field, InitVar, KW_ONLY
from typing import NamedTuple
from enum import Enum
import attr
import attrs
from pydantic import BaseModel


class Probe:
    def m(self):
        ...


class Explicit:
    def __init__(self, a, b=0):
        self.a = a


Explicit(1)
Explicit(a=1, b=2)
Explicit(1, 2, 3)              # OLS01007
Explicit(a=1, c=2)              # OLS01008
Explicit()                      # OLS01007


@dataclass
class Point:
    x: int
    y: Probe
    tags: list = field(default_factory=list)


Point(1, Probe())
Point(x=1, y=Probe())
Point(1, Probe(), [], 4)        # OLS01007
Point(x=1, y=Probe(), z=3)      # OLS01008
Point()                         # OLS01007


@dataclass(frozen=True, kw_only=True, slots=True)
class Frozen:
    a: int
    b: Probe = None


Frozen(a=1, b=Probe())
Frozen(1)                       # OLS01007


@dataclass
class WithPost:
    a: int
    scale: InitVar[int] = 1
    total: int = field(init=False, default=0)


WithPost(1, 2)
WithPost(1)
WithPost(1, 2, 3)               # OLS01007


@dataclass
class Child(Point):
    z: Probe = None


Child(1, Probe(), [], Probe())
Child(1, Probe())


@dataclass
class KwOnlyMarker:
    a: int
    _: KW_ONLY
    b: int = 0


KwOnlyMarker(1, b=2)
KwOnlyMarker(1, 2)              # OLS01007


@dataclass(init=False)
class NoInit:
    a: int


NoInit(1)


class PairNT(NamedTuple):
    a: int
    b: Probe


PairNT(1, Probe())
PairNT(a=1, b=Probe())
PairNT(1)                       # OLS01007
PairNT(1, Probe(), 3)           # OLS01007


@attr.s(auto_attribs=True)
class A1:
    p: Probe
    n: int = 0


A1(Probe())
A1()                            # OLS01007
A1(Probe(), 0, 1)               # OLS01007


@attrs.define
class A2:
    p: Probe
    q: list = attrs.field(factory=list)


A2(Probe())
A2()                            # OLS01007


@attr.s
class A3:
    x = attr.ib()
    y = attr.ib(default=0)


A3(1)
A3()                            # OLS01007
A3(1, 2, 3)                     # OLS01007


class Status(BaseModel):
    name: str
    duration: int = 0


Status(name="x")
Status(nme="typo")
Status("x")                     # OLS01007


class Color(Enum):
    RED = 1
    GREEN = "g"


Color("g")


class Meta(type):
    def __call__(cls, *args, **kwargs):
        return Probe()


class WithMeta(metaclass=Meta):
    pass


WithMeta(1, 2, 3)
