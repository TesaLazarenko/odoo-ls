# A library without stubs (no py.typed, no .pyi): its decorators are not evaluated by the server.
import functools
from collections import OrderedDict


def inject_session(f):
    """Injects the first argument: callers do not give it."""
    @functools.wraps(f)
    def wrapper(*args, **kwargs):
        return f('session', *args, **kwargs)
    return wrapper


def to_count(f):
    """Gives another function: (items) -> int."""
    def count(items):
        return len(items)
    return count


def identity(f):
    return f


@inject_session
def lib_query(session, a, b) -> OrderedDict:
    return OrderedDict()


@to_count
def lib_count(a, b, c):
    ...


@identity
def lib_ident(a) -> OrderedDict:
    return OrderedDict()
