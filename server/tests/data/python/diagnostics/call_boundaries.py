"""Calls that are right at run time and look wrong at first sight, next to those that are wrong."""
import functools
import types
from collections import namedtuple
from typing import Any, Callable, Concatenate, Literal, NamedTuple, NoReturn, ParamSpec, TypedDict, TypeVar, overload  # noqa: F401

from lxml import etree

P = ParamSpec("P")
R = TypeVar("R")


class A:
    def go(self): ...


class B:
    def go(self, x): ...


class SubA(A):
    def go(self, x, y): ...


class Request: ...


# `P` behind `Concatenate` is a signature, not only a number of parameters
def with_request(f: Callable[Concatenate[Request, P], R]) -> Callable[P, R]: ...
def with_prefix(f: Callable[P, R]) -> Callable[Concatenate[int, P], R]: ...


@with_request
def defaults(request: Request, x: int, y: int = 0, *, z: int = 0) -> int: ...
@with_request
def plain(request: Request, x: int) -> int: ...
@with_request
def many(request: Request, *args, **kwargs) -> int: ...
@with_prefix
def prefixed(x: int, y: int = 0) -> int: ...


defaults(1)
defaults(x=1)
defaults(1, z=1)
plain(x=1)
plain(1)
plain(1, 2)  # OLS01007
many(1, 2, 3, a=4)
prefixed(1, 2)
prefixed(1, 2, 3)
prefixed(1, 2, y=3)


# the name given to `namedtuple` is no name of the file
class Foo(namedtuple("Foo", "a b")):
    def __new__(cls, a, b=None):
        return super().__new__(cls, a, b)


Foo(1)
_Args = namedtuple("Args", "a b c")


def Args(args):
    return _Args(*args)


Args([1, 2, 3])
_Args(1, 2, 3)
_Args(1)  # OLS01007
Row = A
_row = namedtuple("Row", "p q")
Row().go()
_row(1, 2).p


# overloads: a matched literal does not hide an overload that the other arguments need
@overload
def rd(kind: Literal["csv"], src: str) -> A: ...
@overload
def rd(kind: str, src: list) -> B: ...
def rd(kind, src): ...


rd("csv", [1]).go(1)
etree.tostring(None, method="c14n", exclusive=True, with_comments=False, strip_text=False)
etree.tostring(None, method="c14n", nothing=False)  # OLS01008


def new_of(klass):
    if isinstance(klass, type):
        return klass.__new__(klass)


# an object with `__get__` is bound when it is reached as an attribute
class Bound:
    def __init__(self, f):
        self.f = f

    def __call__(self, obj, a):
        return self.f(obj, a)

    def __get__(self, obj, t):
        return functools.partial(self.__call__, obj)


class Method:
    def __init__(self, f):
        self.f = f

    def __call__(self, obj, a):
        return self.f(obj, a)

    def __get__(self, obj, t):
        return types.MethodType(self, obj)


class Uses:
    @Bound
    def bound(self, a): ...

    @Method
    def method(self, a): ...


Uses().bound(1)
Uses().method(1)


# match: the type of the subject is kept
def match_known(x: B, y: SubA):
    match x:
        case A() | B():
            x.go(1)
            x.go()  # OLS01007
    match x:
        case A() | B() as o:
            o.go(1)
            o.go()  # OLS01007
    match y:
        case A() as z:
            z.go(1, 2)
            z.go()  # OLS01007


def match_guard(x):
    match x:
        case A() as z if isinstance(z, B):
            z.go(1)
            z.go()  # OLS01007
    match x:
        case A() as z if z.go():
            z.go()
            z.go(1)  # OLS01007


def match_others(x, y: B | str | None):
    match x:
        case A() | "auto":
            x.go(1)
        case A() | _:
            x.go(1)
    match x:
        case (A() | _) as other:
            other.go(1)
    match y:
        case B() | None:
            y.go(1)


# `type(x) is not C` may be an object of a subclass of `C`
def exact_type(x: A | B, y: B, z: B):
    if type(x) is A:
        x.go()
        x.go(1)  # OLS01007
        return
    if not isinstance(x, B):
        x.go()
    if type(y) != type(z):
        y.go(1)


# a function that may return
if Args:  # OLS02009
    def fail(message) -> None: ...
else:
    def fail(message) -> NoReturn: ...


async def die() -> NoReturn: ...


def stop() -> NoReturn: ...


def no_return(flag):
    x = A()
    if flag:
        x = B()
        fail("a")
    x.go()  # OLS01009
    y = A()
    if flag:
        y = B()
        die()  # OLS02008
    y.go()  # OLS01009
    z = A()
    if flag:
        z = B()
        stop()
    z.go()
    z.go(1)  # OLS01007


# typed dictionaries
class Movie(TypedDict, total=False):
    actor: A


def typed_dict(movie: Movie, unknown):
    movie.get("actor", B()).go(1)
    movie.get("actor", default=B()).go(1)
    movie.get("actor", unknown).go(1)
    movie.get("actor", None).go(1)  # OLS01007
    movie.get("actor").go(1)  # OLS01007
    movie.update(actor=A())
    movie.update({"actor": A()})


# a tuple with items of its own
class Own(NamedTuple):
    first: A
    second: A

    def __getitem__(self, index) -> B: ...


class Union(NamedTuple):
    either: A | B
    other: int


def items(own: Own, union: Union):
    own[1].go(1)
    own.first.go(1)  # OLS01007
    either, _ = union
    either.go()
    either.go(1)
    union[0].go(1)
