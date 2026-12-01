class A:
    def m(self, a):
        return a


def cond() -> bool:
    return True


def w01():
    if (y := A()) is not None:
        y.m()  # L12 probe: OLS01007 if y is A
    y.m()  # L13


def w02():
    if (y := A()) and cond():
        y.m()  # L18


def w03():
    if not (y := A()):
        return
    y.m()  # L24


def w04():
    if cond() and (y := A()):
        y.m()  # L29


def w05():
    v = (y := A()) is None
    y.m()  # L34
    return v


def w06():
    if (y := A()) == 1:
        y.m()  # L40


def w07():
    print(y := A())
    y.m()  # L45
