# Errors that the text of a file tells, asserted by tests/diagnostics/source_errors.rs: one case per statement, found
# by its line, which must stay unique and ASCII-only.
import os

from odoo import _


def names(flag, values):
    print(flag, __name__, os)
    print(not_defined_anywhere)
    try:
        print(maybe_of_python_2)
    except NameError:
        pass
    print([inner for inner in values])
    print(types)
    print(late)
    late = 1
    for value in values:
        if flag:
            print(previous)
        previous = value
    return defined_below()


def defined_below():
    return 1
    print("never")


def nothing():
    return
    yield


class Twice:
    def lost(self):
        return 1

    def kept(self):
        return 2

    def lost(self):  # noqa: E301
        return 3

    kept = property(kept)


def statements(name):
    assert (name, "message")
    assert name, "message"
    one, two = 1, 2, 3
    first, *rest = 1, 2, 3
    print("%s %s" % (name,))
    print("%s %s" % (name, one))
    print(_("%s and %s") % (name,))
    print("%(a)s" % {"b": 1})
    print("{} {}".format(name))
    print("{0} {0} {{}}".format(name))
    print("{key}".format(other=two))
    if name:
        raise "text"
    return first, rest
