"""Runtime facts behind the fixtures (python3 -I bin/pycheck.py)."""
import enum, dataclasses, types, sys
from typing import NamedTuple

def check(label, fn):
    try:
        print(f"{label}: OK -> {fn()!r}")
    except Exception as e:
        print(f"{label}: {type(e).__name__}: {e}")

@dataclasses.dataclass
class Point:
    x: int
    y: object
    tags: list = dataclasses.field(default_factory=list)
check("dataclass Point(1, 2, [], 4)", lambda: Point(1, 2, [], 4))
check("dataclass Point(x=1, y=2, z=3)", lambda: Point(x=1, y=2, z=3))
@dataclasses.dataclass(kw_only=True)
class Frozen:
    a: int
check("dataclass kw_only Frozen(1)", lambda: Frozen(1))

class Kind(enum.Enum):
    A = "a"
    def count(self):
        return 1
check("Kind.A.count()", lambda: Kind.A.count())
check("type(Kind.A) is Kind", lambda: type(Kind.A) is Kind)
check("Kind.A.upper()", lambda: Kind.A.upper())
check("Enum functional", lambda: list(enum.Enum("Animal", "ANT BEE")))

def _plain(x):
    return x
class Registry:
    def __init__(self):
        self.unaccent = _plain
        self.on_close = lambda: None
reg = Registry()
check("reg.unaccent('a') (function in instance __dict__)", lambda: reg.unaccent("a"))
check("reg.on_close()", lambda: reg.on_close())
Registry.on_class = _plain
check("reg.on_class() (function on the class: bound)", lambda: reg.on_class() is reg)

mod = types.ModuleType("modga")
exec("def __getattr__(name):\n    if name == 'lazy_value': return 42\n    raise AttributeError(name)", mod.__dict__)
sys.modules["modga"] = mod
check("from modga import lazy_value (PEP 562)", lambda: __import__("modga", fromlist=["lazy_value"]).lazy_value)

class Reg:
    def __init_subclass__(cls, key=None, **kw):
        super().__init_subclass__(**kw)
        cls.key = key
class Reg1(Reg, key="one"):
    pass
check("Reg1.key (__init_subclass__)", lambda: Reg1.key)

class Pair(NamedTuple):
    a: int
    b: str
check("Pair(1,'x')._replace(a=2)", lambda: Pair(1, "x")._replace(a=2))
check("Pair(1,'x')[1]", lambda: Pair(1, "x")[1])

try:
    import attr
    @attr.s
    class A3:
        x = attr.ib()
    check("attrs A3.x at class level", lambda: A3.x)
    import pydantic
    class Status(pydantic.BaseModel):
        name: str
    check("pydantic v1 Status(name='x', nme='typo')", lambda: Status(name="x", nme="typo"))
except ImportError as e:
    print("libs missing", e)
