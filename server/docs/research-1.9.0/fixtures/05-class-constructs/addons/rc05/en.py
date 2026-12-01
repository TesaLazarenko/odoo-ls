import enum
from enum import Enum, IntEnum, Flag, IntFlag, auto, unique
try:
    from enum import StrEnum
except ImportError:
    StrEnum = str
from .probe import Probe


class Color(Enum):
    RED = 1
    GREEN = "g"
    BLUE = auto()

    def describe(self):
        return self.name


Color.RED
Color.RED.value
Color.RED.name
Color.RED.describe(1)               # probe member is an instance -> OLS01007 expected
Color("g")                          # lookup by value
Color["RED"].describe(1)            # probe lookup by name
for c in Color:
    c.describe(1)                   # probe iteration
list(Color)
Color.__members__
len(Color)
Color.RED in Color


class Level(IntEnum):
    LOW = 1
    HIGH = 2


Level.LOW + 1
Level.LOW.bit_length()              # int method on IntEnum member


class Perm(Flag):
    R = auto()
    W = auto()


rw = Perm.R | Perm.W
rw.value


@unique
class Mode(StrEnum):
    A = auto()
    B = "b"


Mode.A.upper()
Mode.A.value

Animal = Enum("Animal", "ANT BEE")  # functional API
Animal.ANT
Animal.ANT.value
Shape = enum.Enum("Shape", ["SQUARE", "CIRCLE"])
Shape.SQUARE.name


class Holder(Enum):
    P = Probe()


Holder.P.value.m(1)                 # probe .value type
Color("g").describe(1)              # probe: call by value -> member (instance)
Color.RED.name.upper(1)             # probe: .name is str


class Kind(Enum):
    A = "a"

    def count(self):                # an own method named like a method of str
        return 1


Kind.A.count()                      # correct in Python: Kind.count(Kind.A)
