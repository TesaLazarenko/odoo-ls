import re
import typing


class A:
    def m(self, a):
        return a


class B:
    def m(self):
        return 1


def cond() -> bool:
    return True


# odoo/tests/common.py (20.0) shape: `callable(p)` in a ternary
class Mock:
    def __init__(self, status: int | typing.Callable[[str], int] = 200):
        self.status = status if callable(status) else lambda _req: status

    def use(self):
        return self.status("r")  # L25


# the same without attribute
def p01(status: int | typing.Callable[[str], int] = 200):
    f = status if callable(status) else lambda _req: status
    return f("r")  # L31


# a parameter union, called directly
def p02(status: int | typing.Callable[[str], int] = 200):
    return status("r")  # L36


# populate/generators/misc.py (20.0) shape
class Gen:
    def __init__(self, expr):
        evaluation = eval(expr)
        if callable(evaluation):
            def checked(**kw):
                return evaluation(**kw)
            self.evaluation = checked
        else:
            self.evaluation = evaluation

    def nxt(self, kwargs):
        if not callable(self.evaluation):
            return self.evaluation
        return self.evaluation(**kwargs)  # L53


# walrus probes
def p03():
    if y := A():
        y.m()  # L59 probe
    z = (w := A())
    w.m()  # L61 probe
    z.m()  # L62 probe


# walrus with re.match and `is not None`
def p04(s: str):
    if (mt := re.match("a", s)) is not None:
        mt.group(1, 2, 3, x=1)  # L68 probe: OLS01008 if mt is Match


# except probe with a method of the exception class itself
class MyErr(Exception):
    def hint(self, a):
        return a


def p05():
    try:
        pass
    except MyErr as e:
        e.hint()  # L81 probe: OLS01007 if e is MyErr


def p06():
    try:
        pass
    except (MyErr, ValueError) as e:
        e.hint()  # L88 probe


def p07():
    try:
        pass
    except* MyErr as eg:
        eg.hint()  # L95 probe (eg is ExceptionGroup, no hint): expected silent


# assignments inside a for body seen after the loop (zero iterations keep B)
def p08(items):
    x = B()
    for _ in items:
        x = A()
    x.m()  # L103 A|B -> OLS01009


# while with a test and assignments in the body
def p09(n):
    x = B()
    while n:
        x = A()
        n -= 1
    x.m()  # L112 A|B -> OLS01009


# else of a for with break
def p10(items):
    x = B()
    for _ in items:
        x = A()
        break
    else:
        return
    x.m()  # L123 only A (else returns, break path assigned A) -> OLS01007


# raise inside nested if: the outer branch does not always exit
def p11():
    x = A()
    if cond():
        x = B()
        if cond():
            raise ValueError()
        else:
            raise KeyError()
    x.m()  # L135 only A -> OLS01007


# try/finally re-raise: return inside try and except
def p12():
    x = A()
    if cond():
        x = B()
        try:
            return 1
        finally:
            pass
    x.m()  # L147 only A -> OLS01007


# match with literal patterns and capture
def p13(v):
    x = A()
    match v:
        case 1:
            x = B()
            return
        case _:
            pass
    x.m()  # L159 only A -> OLS01007


# `with` body that always returns
def p14(cm):
    x = A()
    if cond():
        x = B()
        with cm:
            return
    x.m()  # L169 only A -> OLS01007


# an `except ... as` name does not pick up an outer variable of the same name
def p15():
    err = A()
    try:
        pass
    except MyErr as err:
        err.m()  # L178 err is MyErr here: a diagnostic from A.m would be false
