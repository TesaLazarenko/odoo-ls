import functools
from collections.abc import Iterator
from contextlib import contextmanager
from typing import Callable, TypeVar

from decorator import decorator

T = TypeVar("T")


class Item:
    def ping(self) -> int: ...


def ident(f: T) -> T: ...


def keeps(f):
    f.marker = True
    return f


def loose(f):
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper


def logged(f):
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper


def to_str(f) -> Callable[[int], str]: ...


def to_any(f) -> Callable[..., Item]: ...


@decorator
def with_env(func, self, *args, **kwargs):
    return func(self, *args, **kwargs)


@ident
def by_ident() -> Item: ...


@keeps
def by_keeps() -> Item: ...


@loose
def by_loose() -> Item: ...


@logged
def by_logged() -> Item: ...


@to_str
def by_to_str() -> Item: ...


@to_any
def by_to_any() -> Item: ...


@functools.cache
def by_cache() -> Item: ...


@ident
@loose
def stacked() -> Item: ...


class Holder:
    @loose
    def method(self) -> Item: ...

    def use(self):
        m = self.method()
        m


a = by_ident()
a
b = by_keeps()
b
c = by_loose()
c
d = by_logged()
d
e = by_to_str(1)
e
f = by_to_any()
f
g = by_cache()
g
h = stacked()
h
cleared = by_cache.cache_clear
cleared
wrapped = with_env(by_ident)
wrapped


@contextmanager
def managed() -> Iterator[Item]: ...


with managed() as cm:
    cm


class Registry:
    def __call__(self, f: T) -> T: ...


register = Registry()


@register
def registered() -> Item: ...


rg = registered()
rg


def _caller(func, *args, **kwargs): ...


def plain(x) -> Item: ...


deco_plain = decorator(_caller, plain)
dp = deco_plain(1)
dp


class cache_like:
    def __call__(self, method):
        lookup = decorator(_caller, method)
        return lookup


class WithCache:
    @cache_like()
    def cached(self, x) -> Item: ...


wc = WithCache().cached(1)
wc


# A wrapper whose result says nothing (`return func(...)`): the result of the function.
def audited(func):
    def wrapper(self, x):
        return func(self, x)
    return wrapper


class Order:
    @audited
    def partner(self, x) -> Item: ...

    def use(self):
        p = self.partner(1)
        p


# A callable value shows its signature.
cb = to_str(by_ident)
cb


# A forward reference in a callable type is unknown, not `str`.
def to_fwd(f) -> Callable[[int], "Item"]: ...


@to_fwd
def by_fwd(): ...


fw = by_fwd(1)
fw


# Hover shows what the decorators made of a function.
by_to_str


# A class decorator leaves the class as it is, also when annotated with a base class.
class WorkerBase:
    pass


def register_base(cls: type[WorkerBase]) -> type[WorkerBase]:
    return cls


@register_base
class Worker(WorkerBase):
    def work(self) -> Item: ...


wk = Worker().work()
wk


# `with` on an object of a stub without type arguments: the receiver of `__enter__` (`-> Self`).
with open("x") as opened:
    opened


# Calling an object: the result of its `__call__`.
class Caller:
    def __call__(self, x) -> Item: ...


called = Caller()(1)
called
partial_called = functools.partial(plain, 1)()
partial_called


# A wrapper that does not pass `*args` on as given: calls are not checked, the result of the function.
def with_cursor(f):
    def wrapper(*args, **kwargs):
        args = (1,) + args
        return f(*args, **kwargs)
    return wrapper


@with_cursor
def by_cursor(cr, x) -> Item: ...


lw = by_cursor(1)
lw
