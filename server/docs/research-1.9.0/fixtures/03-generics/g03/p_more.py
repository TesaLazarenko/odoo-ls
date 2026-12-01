import asyncio
import contextlib
from typing import (Annotated, AsyncIterator, Awaitable, ClassVar, Final, Generator, Iterator, Literal,
                    NewType, NoReturn, Never, Self, TypeAlias, TypeGuard, TypeIs, overload)

from .p_limits import Item


def items() -> list[Item]: ...
def maybe() -> Item | None: ...


# ---- comprehensions / lambdas / generators
def comp():
    [x.ping() for x in items()]                    # comprehension variable
    {x.ping() for x in items()}
    {1: x.ping() for x in items()}
    list(x.ping() for x in items())                # generator expression variable
    [x for x in items()][0].ping()                 # element type of list comprehension
    sorted(items(), key=lambda x: x.ping())        # lambda parameter from key=
    max(items(), key=lambda x: 0).ping()           # max with key
    min(items()).ping()
    filter(None, items())


# ---- bool ops / ternary / walrus
def boolops(a: Item | None, b: Item):
    (a or b).ping()                                # BoolOp or
    (a and b).ping()                               # BoolOp and
    (b if a else b).ping()                         # IfExp
    if (w := b):
        w.ping()                                   # walrus


# ---- Self in subclasses / type[T] / cls()
class Base:
    def clone(self) -> Self: ...

    @classmethod
    def make(cls) -> Self: ...

    @classmethod
    def build(cls):
        return cls()

    def ping(self, a): ...


class Child(Base):
    def only_child(self, a, b): ...


def selfs():
    Child().clone().only_child()                   # Self in subclass
    Child.make().only_child()                      # classmethod -> Self in subclass
    Child.build().only_child()                     # cls() inferred
    Base.build().ping()


def make_of[T](cls: type[T]) -> T: ...


def types_(k: type[Item]):
    k().ping()                                     # type[T] instantiate
    make_of(Item).ping()


# ---- overload with Literal
@overload
def opener(mode: Literal["r"]) -> str: ...
@overload
def opener(mode: Literal["rb"]) -> bytes: ...
def opener(mode): ...


def lits():
    opener("rb").decode(1, 2, 3, 4)                # bytes.decode takes <= 2: OLS01007 if bytes
    opener("r").decode()                           # str has no decode -> OLS01001 if str selected
    with open("f", "rb") as fh:
        fh.read().decode(1, 2, 3, 4)               # open(mode="rb") -> BufferedReader -> bytes
    with open("f") as fh2:
        fh2.read().decode()                        # str has no decode


# ---- aliases
ItemList: TypeAlias = list[Item]
type ItemList2 = list[Item]
ItemList3 = list[Item]


def aliases(a: ItemList, b: ItemList2, c: ItemList3):
    a[0].ping()
    b[0].ping()
    c[0].ping()


# ---- TypeGuard / TypeIs
def is_item(x: object) -> TypeGuard[Item]: ...
def is_item2(x: object) -> TypeIs[Item]: ...


def guards(x):
    if is_item(x):
        x.ping()                                   # TypeGuard narrowing
    if is_item2(x):
        x.ping()
    if isinstance(x, Item):
        x.ping()                                   # isinstance (supported)


# ---- Final / ClassVar / Annotated / NewType
CONST: Final = Item()
CONST2: Final[Item] = Item()
ItemId = NewType("ItemId", Item)


class Conf:
    shared: ClassVar[Item]
    tagged: Annotated[Item, "meta"]


def wrappers(n: ItemId, an: Annotated[Item, "x"]):
    CONST.ping()
    CONST2.ping()
    Conf.shared.ping()
    Conf().tagged.ping()
    n.ping()
    an.ping()


# ---- NoReturn / Never
def fail() -> NoReturn: ...
def fail2() -> Never: ...


def unreachable(x: Item | None):
    if x is None:
        fail()
    x.ping()                                       # narrowing after NoReturn


# ---- async
async def fetch() -> Item: ...
async def agen() -> AsyncIterator[Item]:
    yield Item()


def awaitable() -> Awaitable[Item]: ...


async def asyncs():
    (await fetch()).ping()
    (await awaitable()).ping()
    fetch().ping()                                 # coroutine has no ping -> real error
    async for a in agen():
        a.ping()
    t = asyncio.create_task(fetch())
    (await t).ping()


# ---- generators
def gen() -> Generator[Item, None, None]:
    yield Item()


def gen2() -> Iterator[Item]:
    yield Item()


def gen3():
    yield Item()


def gens():
    for g in gen():
        g.ping()
    next(gen2()).ping()
    for g3 in gen3():
        g3.ping()                                  # inferred generator without annotation


# ---- dict.get with default
def dicts(d: dict[str, Item]):
    d.get("k", Item()).ping()
    d.get("k", None).ping()                        # Item | None
    d.setdefault("k", Item()).ping()
    d.pop("k").ping()
    for k, v in sorted(d.items()):
        v.ping()


# ---- enumerate / zip on tuples
def tup(t: tuple[Item, Item], u: tuple[int, Item]):
    for i, x in enumerate(t):
        x.ping()
    for a, b in zip(t, t):
        b.ping()
    for i, y in enumerate(u):
        y.ping()                                   # mixed: unknown ok


# ---- own __getitem__ / with / operators
class Bag:
    def __getitem__(self, k: str) -> Item: ...
    def __add__(self, o: "Bag") -> Item: ...
    def __or__(self, o: "Bag") -> Item: ...
    def __enter__(self) -> Item: ...
    def __exit__(self, *a): ...
    def __iter__(self) -> Iterator[Item]: ...
    def __neg__(self) -> Item: ...
    def __contains__(self, x) -> bool: ...


def owns(b: Bag):
    b["k"].ping()
    (b + b).ping()
    (b | b).ping()
    (-b).ping()
    with b as it:
        it.ping()
    with Bag() as it2:
        it2.ping()
    for z in b:
        z.ping()


@contextlib.contextmanager
def ctx() -> Iterator[Item]:
    yield Item()


def ctxs():
    with ctx() as c:
        c.ping()


def builtin_ops():
    ("a" + "b").upper(1)                           # str + str
    ([1] + [2]).append()                           # list + list
    (1 + 2).bit_length(1)
