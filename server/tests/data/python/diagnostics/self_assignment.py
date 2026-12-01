class Foo:
    def m(self, x):
        return x


class Bar:
    def m(self):
        return 1


def self_reference(d: Foo = None):
    d = Bar() if d is None else d
    return d.m(1)


def branch(d: Foo = None):
    if d is None:
        d = Bar()
    return d.m(1)
