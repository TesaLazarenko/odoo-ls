import functools
from collections.abc import Iterator
from contextlib import contextmanager
from decimal import Decimal
from typing import Any, Callable, TypeVar

from decorator import decorator
from not_a_module_xyz import unknown_deco # OLS02001

T = TypeVar("T")
cond = len("x") > 0


# `decorator.decorator` turns the caller into a decorator that takes the function.
@decorator
def with_env(func, self, *args, **kwargs):
    return func(self, *args, **kwargs)


def entrypoint(self, data): ...


wrapped = with_env(entrypoint)


# A decorator that gives the function back keeps its checks.
def ident(f: T) -> T: ...


def keeps(f):
    f.marker = True
    return f


@ident
def one(x): ...


@keeps
def two(x): ...


one(1)
one() # OLS01007
two(1)
two(1, 2) # OLS01007


# A callable type with the parameters of the method keeps them.
def create_multi(method: Callable[[T, list], T]) -> Callable[[T, list | dict], T]: ...


class Model:
    @create_multi
    def create(self, vals_list): ...


Model().create([])
Model().create() # OLS01007


# A wrapper passing everything through keeps the signature (as pyright reads it).
def loose(f):
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper


@loose
def three(x): ...


three() # OLS01007
three(1)
three(1, 2, 3) # OLS01007


# functools.wraps: the signature of the wrapped function.
def logged(f):
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return wrapper


@logged
def four(x): ...


four(1)
four() # OLS01007


# A wrapper with its own signature, under staticmethod.
def fixed(f):
    def wrapper(a, b):
        return f(a, b)
    return wrapper


class Holder:
    @staticmethod
    @fixed
    def five(a, b): ...


Holder.five(1, 2)
Holder().five(1, 2)
Holder.five(1) # OLS01007


# functools.cache gives an object whose `__call__` passes everything through: checked
# against the function.
@functools.cache
def six(x): ...


six(1)
six(1, 2) # OLS01007


# A callable type with any parameters: calls are not checked.
def any_sig(f) -> Callable[..., int]: ...


# Two candidates, one of them not checked: no OLS01009.
if cond:
    @any_sig
    def seven(x): ...
else:
    def seven(x): ...

seven(1, 2) # OLS01007


# contextmanager keeps the parameters of the generator function.
@contextmanager
def managed(x) -> Iterator[int]: ...


with managed(1):
    pass
with managed(): # OLS01007
    pass


# An object with `__call__` giving the function back keeps its checks.
class Registry:
    def __call__(self, f: T) -> T: ...


register = Registry()


@register
def registered(x): ...


registered(1)
registered() # OLS01007


# `decorator(caller, func)` is the function decorated (Odoo 18 ormcache).
def _caller(func, *args, **kwargs): ...


class cache_like:
    def __call__(self, method):
        lookup = decorator(_caller, method)
        return lookup


class WithCache:
    @cache_like()
    def cached(self, x): ...


WithCache().cached(1)
WithCache().cached() # OLS01007


# A decorator usable with or without parentheses: one of its results is the function, the
# other (`deco` for `func=None`) says nothing about `f`: the function itself.
REGISTRY = {}


def register(func=None, *, name=None):
    def deco(f):
        REGISTRY[name or f.__name__] = f
        return f
    if func is None:
        return deco
    return deco(func)


@register
def handler(a, b): ...


handler(1, 2)
handler(1) # OLS01007


# Several possible wrappers or results: the function itself.
def register2(func=None, *, name=None):
    def deco(f):
        def wrapper(self, *args, **kwargs):
            return f(self, *args, **kwargs)
        return wrapper
    if func is None:
        return deco
    return deco(func)


def two_ways(f):
    def first(a): ...
    def second(a, b, c): ...
    if cond:
        return first
    return second


@two_ways
def tw(a, b): ...


tw(1, 2)


class Registered:
    @register
    def m(self, x): ...

    @register2
    def n(self, x): ...

    def use(self):
        self.m(1)
        self.n(1)
        self.m() # OLS01007


# A decorator returning its annotated parameter, or one with a default.
def hook(func: Callable[..., Any]):
    return func


def hook_default(func=print):
    return func


@hook
def on_event(a, b): ...


@hook_default
def on_default(a, b): ...


on_event(1, 2)
on_event(1) # OLS01007
on_default(1, 2)
on_default(1) # OLS01007


# A decorator made by a decorator (`decorator.decorator`).
@decorator
def safe(func, *args, **kwargs):
    try:
        return func(*args, **kwargs)
    except Exception:
        return False


@safe
def target(a, b): ...


target(1, 2)
target(1) # OLS01007


class WithEnv:
    @with_env
    def m(self, a): ...

    def use(self):
        self.m(1)
        self.m() # OLS01007


# A wrapper with another signature: checked against the wrapper.
def inject_cursor(f):
    def wrapper(self, x):
        return f(self, None, x)
    return wrapper


def first_of_two(f):
    def wrapper(a):
        return f(a, 0)
    return wrapper


class Cursor:
    @inject_cursor
    def m1(self, cr, x): ...

    # functools.wraps over it: the signature of the wrapper it wraps
    @logged
    @inject_cursor
    def m2(self, cr, x): ...


Cursor().m1(1)
Cursor().m1(1, 2) # OLS01007
Cursor().m2(1)
Cursor().m2(1, 2) # OLS01007


@first_of_two
def w1(a, b): ...


w1(1)
w1(1, 2) # OLS01007


# An unresolved decorator, a PEP 695 identity: the function itself.
@unknown_deco
def u1(a, b): ...


def ident695[C: Callable](f: C) -> C: ...


@ident695
def p1(a, b): ...


u1(1, 2)
u1(1) # OLS01007
p1(1, 2)
p1(1) # OLS01007


# A wrapper that passes on other arguments than it is given: calls are not checked.
def with_cr(f):
    @functools.wraps(f)
    def inner(*args, **kwargs):
        return f(1, *args, **kwargs)
    return inner


@with_cr
def cr1(cr, a, b): ...


cr1(1, 2)


# A method wrapper passing on its parameters and `*args` unchanged: the signature of the method.
def method_wrapper(f):
    @functools.wraps(f)
    def wrapper(self, *args, **kwargs):
        return f(self, *args, **kwargs)
    return wrapper


class Wrapped:
    @method_wrapper
    def m(self, a): ...


Wrapped().m(1)
Wrapped().m(1, 2) # OLS01007


# `update_wrapper(w, f)` and `wraps(f)` on a wrapper with parameters of its own: the wrapper is called.
def updated(f):
    def wrapper(b):
        return f(1, b)
    return functools.update_wrapper(wrapper, f)


def wraps_own(f):
    @functools.wraps(f)
    def wrapper(b):
        return f(1, b)
    return wrapper


@updated
def up1(a, b): ...


@wraps_own
def own1(a, b): ...


up1(2)
own1(2)
own1(2, 3) # OLS01007


# A class decorator giving something else than a class: the name is that (`C = d(C)`).
def to_instance(cls):
    return cls()


def to_factory(cls):
    def make(x):
        return cls()
    return make


@to_instance
class Singleton:
    def get(self): ...


@to_factory
class Made:
    def m(self): ...


class NotDecorated:
    def get(self): ...


Singleton.get()
Made(1)
Made(1, 2) # OLS01007
NotDecorated.get() # OLS01007


# `update_wrapper` on a wrapper passing everything through: the signature of the function.
def through(f):
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return functools.update_wrapper(wrapper, f)


@through
def thr1(a, b): ...


thr1(1, 2)
thr1(1) # OLS01007


# The result of a callable type or of `__call__` naming an imported class: the class.
def c_imported() -> Callable[[int], Decimal]: ...


class CallsImported:
    def __call__(self, x) -> Decimal: ...


def to_decimal(f) -> Callable[..., Decimal]: ...


@to_decimal
def dec1(a): ...


c_imported()(1).quantize() # OLS01007
CallsImported()(1).quantize() # OLS01007
dec1(1).quantize() # OLS01007
c_imported()(1).quantize(Decimal(1))


# A wrapper that does not pass `*args` on as given (bound again, the function called without them, taken apart, a
# named keyword added): which arguments the function takes is not known, calls are not checked.
def rebinds(f):
    def wrapper(*args, **kwargs):
        args = (1,) + args
        return f(*args, **kwargs)
    return wrapper


def fills(f):
    def wrapper(*args, **kwargs):
        if not args:
            return f(1)
        return f(*args, **kwargs)
    return wrapper


def takes_apart(f):
    def wrapper(*args, **kwargs):
        first, rest = args[0], args[1:]
        return f(first, 1, *rest, **kwargs)
    return wrapper


def adds_keyword(f):
    def wrapper(*args, **kwargs):
        return f(*args, cr=1, **kwargs)
    return wrapper


def method_rebinds(f):
    @functools.wraps(f)
    def wrapper(self, *args, **kwargs):
        args = (1,) + args
        return f(self, *args, **kwargs)
    return wrapper


def method_adds_keyword(f):
    @functools.wraps(f)
    def wrapper(self, *args, **kwargs):
        return f(self, *args, cr=1, **kwargs)
    return wrapper


@rebinds
def rb1(cr, a): ...


@fills
def fl1(a): ...


@takes_apart
def ta1(a, cr, b): ...


@adds_keyword
def ak1(a, cr): ...


class NotAsGiven:
    @method_rebinds
    def m1(self, cr, a): ...

    @method_adds_keyword
    def m2(self, a, cr): ...


rb1(2)
fl1()
ta1(1, 2)
ak1(1)
NotAsGiven().m1(2)
NotAsGiven().m2(1)


# A class with `__call__(self, *args, **kwargs)` and `functools.partial` may add arguments: not checked.
class Injects:
    def __init__(self, f):
        self.f = f

    def __call__(self, *args, **kwargs):
        return self.f(1, *args, **kwargs)


def partially(f):
    return functools.partial(f, 1)


@Injects
def inj1(cr, a): ...


@partially
def part1(cr, a): ...


inj1(2)
part1(2)


# A wrapper filtering its keyword arguments passes `*args` on as given (Odoo `http.route`), `lru_cache` and
# `singledispatch` pass everything through: checked against the function.
def route_like(f):
    @functools.wraps(f)
    def wrapper(self, *args, **params):
        params_ok = {key: value for key, value in params.items() if key}
        return f(self, *args, **params_ok)
    return wrapper


class Routed:
    @route_like
    def page(self, a): ...


@functools.lru_cache
def lru1(a): ...


@functools.singledispatch
def sd1(a): ...


Routed().page(1)
Routed().page() # OLS01007
lru1(1)
lru1(1, 2) # OLS01007
sd1(1)
sd1() # OLS01007


# A wrapper that reads `*args` (a log, a test, a copy kept as Odoo `check_identity` does) and passes them on as
# given: checked against the function.
def identity_checked(fn):
    @functools.wraps(fn)
    def wrapped(self, *args, **kwargs):
        if cond:
            return fn(self, *args, **kwargs)
        return {"request": [fn.__name__, args, kwargs]}
    return wrapped


def logs_args(f):
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        print("call", args, kwargs)
        return f(*args, **kwargs)
    return wrapper


def counts_args(f):
    def wrapper(*args, **kwargs):
        if len(args) > 10:
            raise ValueError()
        return f(*args, **kwargs)
    return wrapper


def reads_first(f):
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        first = args[0]
        print(*args)
        return f(*args, **kwargs)
    return wrapper


def never_calls(f):
    def wrapper(*args, **kwargs):
        return None
    return wrapper


# the function is called, but not with the arguments given: not checked
def prints_then_fixed(f):
    def wrapper(*args, **kwargs):
        print(*args)
        return f(1)
    return wrapper


class Checked:
    @identity_checked
    def action(self, a): ...

    @reads_first
    def first(self, a): ...


@logs_args
def la1(a): ...


@counts_args
def ca1(a): ...


@never_calls
def nc1(a): ...


@prints_then_fixed
def pf1(cr): ...


Checked().action(1)
Checked().action() # OLS01007
Checked().action(1, 2) # OLS01007
Checked().first(1)
Checked().first() # OLS01007
la1(1)
la1() # OLS01007
ca1(1)
ca1() # OLS01007
nc1(1)
nc1() # OLS01007
pf1(1, 2, 3)
