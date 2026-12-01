from typing import Dict, Generic, Iterable, Iterator, List, Mapping, Optional, Protocol, Self, Sequence, Type, TypeVar

T = TypeVar("T")
K = TypeVar("K")
V = TypeVar("V")


class Item:
    def ping(self) -> int: ...


class Registry(dict, Generic[K, V]):
    def lookup(self, key: K) -> V: ...


class Box(Generic[T]):
    def __init__(self, value: T): ...

    def get(self) -> T: ...

    def items(self) -> List[T]: ...


class ItemList(List[Item]):
    pass


class Proto(Protocol[T]):
    def take(self) -> T: ...


class StrMap(Mapping[str, Item]):
    pass


class ItemBox(Box[Item]):
    pass


def items() -> list[Item]: ...
def old_items() -> List[Item]: ...
def mapping() -> dict[str, Item]: ...
def old_mapping() -> Dict[str, Item]: ...
def maybe() -> Optional[Item]: ...
def klass() -> type[Item]: ...
def old_klass() -> Type[Item]: ...
def boxed() -> Box[Item]: ...
def registry() -> Registry[str, Item]: ...
def seq() -> Sequence[Item]: ...
def it() -> Iterator[Item]: ...
def nested() -> list[list[Item]]: ...


# Methods of stubs on receivers without type arguments, before any typed call of them.
untyped_list = []
order_n1 = untyped_list.count(1)
order_n1
untyped_dict = {}
order_g1 = untyped_dict.get("k", False)
order_g1


def params(xs: list[Item], m: dict[str, Item], cls: type[Item], box: Box[Item]):
    xs[0]
    m["a"]
    cls
    box.get()


a = items()[0]
a
b = old_items()[0]
b
for c in items():
    c
d = mapping()["x"]
d
e = mapping().get("x")
e
for f in mapping().values():
    f
g = old_mapping()["x"]
g
h = maybe()
h
i = klass()
i
j = old_klass()
j
k = boxed().get()
k
l = registry().lookup("x")
l
m = ItemList()[0]
m
n = seq()[0]
n
for o in it():
    o
p = next(it())
p
q = nested()[0][0]
q
r = boxed().items()[0]
r
s = ItemBox().get()
s
t = StrMap()["x"]
t
annotated: list[Item] = []
annotated[0]


def first(xs: Iterable[T]) -> T: ...
def pair(key: K, value: V) -> Dict[K, V]: ...
def ident(x: T) -> T: ...


u = first(items())
u
w = pair("a", Item())["a"]
w
x = ident(Item())
x
y = sorted(items())[0]
y
z = mapping().get("x", Item())
z
for (pos, val) in enumerate(items()):
    val
sorted(items())
sr = sorted(items())
sr
from collections.abc import Iterable as AbcIterable
def first2(xs: AbcIterable[T]) -> T: ...
f2 = first2(items())
f2
AbcIterable
for (key, value) in mapping().items():
    key
    value
for name, item in mapping().items():
    item
built = Box(Item())
built.get()
copied = list(items())[0]
copied
en = enumerate(items())
en
nx = next(en)
nx
for e2 in enumerate(items()):
    e2


class Stack[S]:
    def __init__(self, first: S): ...

    def top(self) -> S: ...


class ItemStack(Stack[Item]):
    pass


def last[L](values: list[L]) -> L: ...


s1 = Stack(Item()).top()
s1
s2 = ItemStack(Item()).top()
s2
s3 = last(items())
s3
def stacked() -> Stack[Item]: ...
s4 = stacked().top()
s4
shown = mapping()
shown
def plain_box() -> Box: ...
unbound = plain_box().get()
unbound
def parse_as(type_: type[T], raw: str) -> T: ...
def klass_of(value: T) -> type[T]: ...
parsed = parse_as(Item, "x")
parsed
klass2 = klass_of(Item())
klass2
# A tuple of different types: no item type by index or iteration.
def two() -> tuple[list[int], dict[str, int]]: ...
two()[1].pop("k", None)
second = two()[1]
second.pop("k", None)
second
def hetero() -> tuple[int, Item]: ...
for het in hetero():
    het
def homo() -> tuple[Item, ...]: ...
hom = homo()[0]
hom
# Keyword arguments are matched by name.
def rows() -> list[dict[str, int]]: ...
best = max(rows(), key=lambda r: r["score"])
best.pop("score", None)
best
low = min(rows(), key=lambda r: r["score"])
low.pop("score", None)
low
for by_key in sorted(items(), key=lambda i: i.ping()):
    by_key
# Several types after substitution or merging: a union.
def either() -> Item | int: ...
either_v = either()
either_v
other_default = mapping().get("x", False)
other_default
# Forward references are not the type `str`.
def fwd_list() -> list["Item"]: ...
fw_item = fwd_list()[0]
fw_item
class FwdMap(Mapping[str, "Item"]):
    pass
fw_got = FwdMap().get("k")
fw_got
def fwd_opt() -> Optional["Item"]: ...
fw_opt = fwd_opt()
fw_opt
# A method called through the class.
class Conv(Generic[T]):
    def conv(self, x: V) -> V: ...
via_class = Conv.conv(Conv(), Item())
via_class
# The same methods of stubs after a typed call of them: still unknown.
typed_list: list[Item] = []
order_typed = typed_list.count(Item())
order_typed
order_n2 = untyped_list.count(1)
order_n2
order_g2 = untyped_dict.get("k", False)
order_g2
# A tuple of several types by integer literal index.
first_of_two = two()[0]
first_of_two
last_of_two = two()[-1]
last_of_two
# dict() from tuples of two types.
def pairs() -> list[tuple[str, Item]]: ...
from_pairs = dict(pairs())
from_pairs_value = from_pairs["k"]
from_pairs_value
# A forward reference in a union is not the type `str`.
def fwd_union() -> "Item" | None: ...
fw_union = fwd_union()
fw_union
def fwd_typo() -> "Lator" | None: ...
fw_typo = fwd_typo()
fw_typo
# Data members and properties of a generic class.
class Holder(Generic[T]):
    value: T

    @property
    def prop(self) -> T: ...

    def clone(self) -> Self: ...

    def get(self) -> T: ...
def held() -> Holder[Item]: ...
member_value = held().value
member_value
property_value = held().prop
property_value
self_value = held().clone().get()
self_value
# zip binds the type variables of its constructor.
def ints() -> list[int]: ...
for zi, zn in zip(items(), ints()):
    zi
    zn
# Type variables bound from keyword arguments.
kw_box = Box(value=Item()).get()
kw_box
# Bounds and constraints of type variables, literal types.
from typing import Literal


class Base:
    def hello(self) -> int: ...


BoundT = TypeVar("BoundT", bound=Base)
ConstrT = TypeVar("ConstrT", int, str)
FwdT = TypeVar("FwdT", bound="Later")


def bounded(x: BoundT, y: ConstrT, z: FwdT):
    bx = x.hello()
    bx
    cy = y
    cy
    fz = z
    fz


class Later: ...


def pep695_bounded[P: Base, Q: (int, bytes)](p: P, q: Q):
    pb = p.hello()
    pb
    qc = q
    qc


def literals(mode: Literal["a", "b"], mixed: Literal[1, "x", None], flag: Literal[True]):
    lm = mode
    lm
    lx = mixed
    lx
    lf = flag
    lf


def unions(value: Item | Base):
    uv = value
    uv
    up = value.ping()
    up
# Type variables bound through parameters of callable type.
from collections import defaultdict


def make_item() -> Item: ...


def make_item_from(n: int) -> Item: ...


map_object = map(lambda n: Item(), [1])
map_object
map_of_function = map(make_item_from, [1])
map_of_function
for mapped in map(lambda n: Item(), [1]):
    mapped
for mapped_v in map_object:
    mapped_v
for mapped_f in map(make_item_from, [1]):
    mapped_f
by_default = defaultdict(make_item)["x"]
by_default
by_lambda = defaultdict(lambda: Item())["x"]
by_lambda
# TypeVarTuple: the types of several arguments, in order.
from typing import TypeVarTuple, Unpack

Ts = TypeVarTuple("Ts")


def pack(*args: *Ts) -> tuple[*Ts]: ...


def pack_unpack(*args: Unpack[Ts]) -> tuple[Unpack[Ts]]: ...


def pep_pack[*Us](*args: *Us) -> tuple[*Us]: ...


packed = pack(1, "a")
packed
packed_old = pack_unpack(Item(), 1)
packed_old
packed_pep = pep_pack(1.5)
packed_pep
first_of_pack = pack(Item(), 1)[0]
first_of_pack
