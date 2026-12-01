# 04. Returned parameter through a local alias, annotated parameter
from collections import OrderedDict
from typing import Any, Callable


def alias_annotated(func: Callable[..., Any]):
    g = func
    return g


def alias_plain(func):
    g = func
    return g


@alias_annotated
def one(a, b) -> OrderedDict:
    return OrderedDict()


@alias_plain
def two(a, b) -> OrderedDict:
    return OrderedDict()


one(1, 2)                    # L26 silent
one(1)                       # L27 real error: OLS01007 if the function is kept
one(1, 2).move_to_end()      # L28 probe
two(1)                       # L29 real error: OLS01007 (documented as supported)
two(1, 2).move_to_end()      # L30 probe
