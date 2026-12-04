# Comprehensions, lambdas and `:=` wherever they stand, names bound in handlers, bases that are one of several classes
# (findings B5, B7, B8 and B9 of the 1.9.0 review).
import sys


class A:
    def one(self, a):
        return self

    def me(self):
        return self


class B:
    def one(self, a, b):
        return self

    def me(self):
        return self


def lst_a() -> list[A]:
    return []


def get_a() -> A:
    return A()


def get_b() -> B:
    return B()


def b7(c):
    x = B()
    [x.one(1) if c else x.one(1) for x in lst_a()]
    [c and x.one(1) for x in lst_a()]
    [[x.one(1) for y in c] for x in lst_a()]
    f"{[x.one(1) if c else 1 for x in lst_a()]}"
    any(not x.one(1) or x.one(1) for x in lst_a())
    [x.one(1, 2) if c else 1 for x in lst_a()]  # OLS01007
    return x


def b8(c):
    x = B()
    y = B()
    r = sorted(x.one(1) for x in lst_a()).index(1)
    ",".join([x.one(1) for x in lst_a()]).strip()
    {i: x.one(1) for i, x in enumerate(lst_a())}.get(c)
    {i: x.one(1, 2) for i, x in enumerate(lst_a())}.get(c)  # OLS01007
    if (y := get_a()).me():
        y.one(1)
    return r


def b8_match(c):
    x = B()
    match [x.one(1) for x in lst_a()]:
        case [1]:
            pass
    c[::[x.one(1) for x in lst_a()][0]]
    c[:(x2 := get_a()).me():]
    x2.one(1)
    c[::(x3 := get_a()).me()]
    x3.one(1)
    try:
        pass
    except [x.one(1) for x in lst_a()][0]:
        pass
    return x


def b9(c):
    y = B()
    if [1 for x in c if (y := get_a())]:
        y.one(1)


def b9b(c):
    y = B()
    [((y := get_a()), y.one(1)) for x in c]


def b9c():
    x = B()
    if any((y := x) for x in lst_a()):
        y.one(1)
        y.one(1, 2)  # OLS01007


def b9d(c):
    y = B()
    [1 for x in c for z in (y := lst_a())]
    return y


if sys.argv:
    class Compat:
        def go(self, a):
            pass
else:
    class Compat:
        def go(self, a, b):
            pass


class Use(Compat):
    def run(self):
        if sys.argv:
            self.go(1)
        else:
            self.go(1, 2)


Use().go(1, 2)


class Sub(Use):
    def go(self, a, b, c):
        if a:
            super().go(1, 2)


class Plain(Compat):
    def go(self, *args):
        super().go(1, 2)


class Other:
    def mine(self, a):
        pass


class UseOther(Compat, Other):
    pass


UseOther().mine(1, 2)  # OLS01007


if sys.argv:
    class Same:
        def go(self, a):
            pass
else:
    class Same:
        def go(self, a):
            pass


class UseSame(Same):
    pass


UseSame().go(1, 2)  # OLS01007


def after_use(c):
    y = B()
    [(y.one(1, 2), (y := get_b())) for x in c]
    [y.one(1) for x in c if (y := get_a())]
    [y.one(1, 2) for x in c if (y := get_a())]  # OLS01007


def lambda_where_it_stands(data):
    rec = get_a()
    data.filtered(lambda d: rec.one(1)).name = 1
    rec = get_b()
    rec.one(1, 2)
    later = lambda: after.one(1, 2)
    after = get_b()
    return later


def lambda_in_a_loop(data):
    last = None
    for d in data:
        if last:
            sorted(data, key=lambda x: last.one(1))  # OLS01007
        last = get_b()
