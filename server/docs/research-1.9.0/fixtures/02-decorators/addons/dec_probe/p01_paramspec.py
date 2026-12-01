# 01. ParamSpec: P.args / P.kwargs, Concatenate
import functools
from collections import OrderedDict
from typing import Callable, Concatenate, ParamSpec, TypeVar

P = ParamSpec('P')
R = TypeVar('R')


# A decorator that injects the first argument (Concatenate drops it from the signature).
def with_cr(f: Callable[Concatenate[int, P], R]) -> Callable[P, R]:
    def inner(*args: P.args, **kwargs: P.kwargs) -> R:
        return f(1, *args, **kwargs)
    return inner


@with_cr
def g(cr, a, b) -> OrderedDict:
    return OrderedDict()


g(1, 2)                      # L22 correct in Python: must be silent
g(1, 2).move_to_end()        # L23 probe: OLS01007 if the result type is known
g(1)                         # L24 real error (missing b): should be reported


# The same without annotations: a pass-through wrapper that injects an argument.
def with_cr_plain(f):
    @functools.wraps(f)
    def inner(*args, **kwargs):
        return f(1, *args, **kwargs)
    return inner


@with_cr_plain
def h(cr, a, b) -> OrderedDict:
    return OrderedDict()


h(1, 2)                      # L40 correct in Python: must be silent
h(1, 2).move_to_end()        # L41 probe


# P without Concatenate: the signature is kept.
def logged(f: Callable[P, R]) -> Callable[P, R]:
    def inner(*args: P.args, **kwargs: P.kwargs) -> R:
        return f(*args, **kwargs)
    return inner


@logged
def k(a, b) -> OrderedDict:
    return OrderedDict()


k(1, 2)                      # L56 silent
k(1)                         # L57 real error: should be OLS01007
k(1, 2).move_to_end()        # L58 probe


# Concatenate that adds an argument in front (method-like: self injected by the caller).
def needs_ctx(f: Callable[P, R]) -> Callable[Concatenate[str, P], R]:
    def inner(ctx: str, *args: P.args, **kwargs: P.kwargs) -> R:
        return f(*args, **kwargs)
    return inner


@needs_ctx
def m(a) -> OrderedDict:
    return OrderedDict()


m('ctx', 1)                  # L73 correct: silent
m('ctx', 1).move_to_end()    # L74 probe
