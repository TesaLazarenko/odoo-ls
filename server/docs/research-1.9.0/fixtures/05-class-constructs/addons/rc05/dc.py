import dataclasses
from dataclasses import dataclass, field, InitVar, replace, asdict, fields as dc_fields, KW_ONLY
from .probe import Probe


@dataclass
class Point:
    x: int
    y: Probe
    tags: list = field(default_factory=list)


pt = Point(1, Probe())            # line 13: real ctor of 2..3 args
pt.y.m(1)                          # probe: type of field from annotation -> OLS01007?
pt2 = Point(1, Probe(), [], 4)     # wrong in Python: 4 args > 3 (TypeError)
pt3 = Point(x=1, y=Probe(), z=3)   # wrong in Python: unexpected keyword z
pt4 = Point()                      # wrong in Python: missing x, y
pt.__dataclass_fields__            # synthesized class attribute
pt.__match_args__
r = replace(pt, x=2)               # dataclasses.replace -> Point
r.y.m(1)                           # probe: replace returns Point?
asdict(pt)["x"]
dc_fields(pt)[0].name


@dataclass(frozen=True, kw_only=True, slots=True)
class Frozen:
    a: int
    b: Probe = None


f = Frozen(a=1, b=Probe())
f.b.m(1)                           # probe
Frozen(1)                          # wrong in Python: kw_only


@dataclass
class WithPost:
    a: int
    scale: InitVar[int] = 1
    total: int = field(init=False, default=0)

    def __post_init__(self, scale):
        self.total = self.a * scale


wp = WithPost(1, 2)
wp.total


@dataclass
class Child(Point):
    z: Probe = None


c = Child(1, Probe(), [], Probe())
c.z.m(1)                            # probe
c.y.m(1)                            # probe through base


class Plain:
    @dataclasses.dataclass
    class Inner:
        v: Probe


Plain.Inner(Probe()).v.m(1)         # probe


@dataclass
class KwOnlyMarker:
    a: int
    _: KW_ONLY
    b: int = 0


KwOnlyMarker(1, b=2)
pt.tags.append(1, 2)               # probe: field typed by its annotation `list` -> OLS01007 expected
