from . import scope_cases
from .scope_cases import ScopedClass, scoped_total as total


def scoped_import():
    return scope_cases.scoped_function(scoped_arg=1, other_arg=2)


def scoped_helper(p: "ScopedClass", q: "scope_cases.ScopedClass"):
    match p:
        case {"x": scoped_key, **scoped_others}:
            return scoped_key, scoped_others
        case [scoped_key, *scoped_others]:
            return scoped_key, scoped_others, total
        case ScopedClass() as scoped_key:
            return scoped_key, p.signed(scoped_sign=1)
