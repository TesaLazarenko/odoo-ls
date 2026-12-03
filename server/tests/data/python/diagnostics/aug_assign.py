from datetime import date, timedelta
from typing import Iterator, Self
from dateutil.relativedelta import relativedelta


class InPlace:
    def __iadd__(self, other):
        return self

    def one(self, a):
        pass


class Other:
    def two(self, a):
        pass


class Plus:
    def __add__(self, other) -> Other:
        return Other()

    def one(self, a):
        pass


class Plain:
    def one(self, a):
        pass


class Sets:
    def __ior__(self, other) -> "Other":
        return Other()

    def one(self, a):
        pass


def dated():
    d = date.today()
    d.replace(hour=2)  # OLS01008
    d += relativedelta(hours=1)
    d.replace(hour=3)


def days():
    d = date.today()
    d += timedelta(days=1)
    d.replace(hour=3)  # OLS01008


def in_place():
    x = InPlace()
    x += Plain()
    x.one(1, 2)  # OLS01007
    x += dated()
    x.one(1, 2)  # OLS01007


def result():
    x = Plus()
    x.one()  # OLS01007
    x += Plain()
    x.two()  # OLS01007
    x.two(1)


def other_in_place():
    x = Sets()
    x |= Plain()
    x.two()  # OLS01007


def unknown():
    x = Plain()
    x += Plain()
    x.one()


def own_value():
    x = Plus()
    x += x.one()  # OLS01007
    x.two()  # OLS01007


def branch(c):
    x = Plus()
    if c:
        x += Plain()
        x.two()  # OLS01007
    else:
        x.one()  # OLS01007
    for _i in range(3):
        x += Plain()


def same_line():
    x = Plus()
    x += Plain(); x.two()  # OLS01007
    x = Plus();x += Plain();x.two()  # OLS01007


def kept(y):
    values = []
    values += y
    values.append()  # OLS01007
    names = {}
    names |= y
    names.keys(1)  # OLS01007


counter = Plus()


def declared_global():
    global counter
    counter += Plain()
    counter = Plus()


def nested():
    x = Plus()

    def inner():
        nonlocal x
        x += Plain()
        return x
    return inner


VALUE = Plus()
VALUE += Plain()
VALUE.two()  # OLS01007


def reads():
    VALUE.two()  # OLS01007


class Body:
    x = Plus()
    x += Plain()
    x.two(1)


def text():
    name = 'a'
    name += 'b'
    name.encode(1, 2, 3)  # OLS01007


class Refuses:
    def __iadd__(self, other: Plain) -> Self:
        return self

    def __add__(self, other: Other) -> Other:
        return other

    def one(self, a):
        pass


def refused():
    x = Refuses()
    x += Plain()
    x.one()  # OLS01007
    x = Refuses()
    x += Other()
    x.two()  # OLS01007


def either(c):
    x = Plus()
    if c:
        x += Plain()
    x.one(1)
    x.two(1)
    x.one()  # OLS01007
    x.two()  # OLS01007


def given(x):
    x += Plain()
    x.two()


def twice():
    x = Plus()
    x += Plain()
    x = Plain()
    x.one()  # OLS01007


def checked(x: Plus):
    x += Plain()
    if isinstance(x, Plain):
        x.one()  # OLS01007
    else:
        x.two()  # OLS01007


def containers(y):
    ids = set()
    ids |= y
    ids.add()  # OLS01007
    total = 0.0
    total += 1
    total.hex(1)  # OLS01007
    s = ''
    s += y
    s.encode(1, 2, 3)


def total(a, b):
    pass


class Numbers:
    def __iter__(self) -> "Iterator[Plain]": ...
    def __iadd__(self, other) -> Self: ...


# a `+=` that changes nothing in a branch: one type, also where it is iterated
def iterated(c):
    numbers = Numbers()
    if c:
        numbers += c
    for number in numbers:
        number.one()  # OLS01007
    sums = Plus()
    if c:
        sums = sums + Plain()
        sums += 1


# a name bound on some ways only is the one of the function, not of the module
def outer_name(fs):
    for f in fs:
        total = Plain()
        total += f
    return lambda: total.one(1)


def outer_call(fs):
    for f in fs:
        total = f
        total += f
    return total(1)
