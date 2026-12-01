# 02. functools.update_wrapper
import functools
from collections import OrderedDict


# The wrapper has a signature of its own, made to look like f with update_wrapper.
def drop_first(f):
    def wrapper(b):
        return f(None, b)
    return functools.update_wrapper(wrapper, f)


@drop_first
def one(a, b) -> OrderedDict:
    return OrderedDict()


one(2)                       # L18 correct in Python (wrapper(b)): must be silent
one(2).move_to_end()         # L19 probe


# The wrapper passes everything through.
def through(f):
    def wrapper(*args, **kwargs):
        return f(*args, **kwargs)
    return functools.update_wrapper(wrapper, f)


@through
def two(a, b) -> OrderedDict:
    return OrderedDict()


two(1, 2)                    # L34 silent
two(1)                       # L35 real error at runtime (f misses b): may be reported
two(1, 2).move_to_end()      # L36 probe


# update_wrapper called as a statement, the wrapper returned.
def stmt(f):
    def wrapper(b):
        return f(None, b)
    functools.update_wrapper(wrapper, f)
    return wrapper


@stmt
def three(a, b) -> OrderedDict:
    return OrderedDict()


three(2)                     # L52 correct: silent
three(1, 2)                  # L53 real error (wrapper takes 1): should be OLS01007


# functools.wraps called as an expression on a wrapper of its own signature.
def wraps_expr(f):
    def wrapper(b):
        return f(None, b)
    return functools.wraps(f)(wrapper)


@wraps_expr
def four(a, b) -> OrderedDict:
    return OrderedDict()


four(2)                      # L68 correct in Python (wrapper(b)): must be silent


# @functools.wraps on a wrapper with parameters of its own.
def wraps_own(f):
    @functools.wraps(f)
    def wrapper(b):
        return f(None, b)
    return wrapper


@wraps_own
def five(a, b) -> OrderedDict:
    return OrderedDict()


five(2)                      # L84 correct in Python (wrapper(b)): must be silent
