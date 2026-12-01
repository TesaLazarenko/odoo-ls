import sys
from typing import NoReturn, TypeGuard

from typing_extensions import TypeIs


class A:
    def m(self, a):
        return a


class B:
    def m(self):
        return 1


def cond() -> bool:
    return True


def die() -> NoReturn:
    raise SystemExit(1)


def is_a(v) -> TypeGuard[A]:
    return isinstance(v, A)


def is_a2(v) -> TypeIs[A]:
    return isinstance(v, A)


# 1. baseline: flow merge A|B (not union alternatives)
def c01():
    x = A()
    if cond():
        x = B()
    x.m(1)  # L38 A|B: expect OLS01009 (honest: B.m does not take it)


# 2. isinstance narrows (supported)
def c02():
    x = A()
    if cond():
        x = B()
    if isinstance(x, A):
        x.m(1)  # L47 silent expected


# 3. isinstance tuple
def c03():
    x = A()
    if cond():
        x = B()
    if isinstance(x, (A,)):
        x.m(1)  # L56


# 4. not isinstance + return
def c04():
    x = A()
    if cond():
        x = B()
    if not isinstance(x, A):
        return
    x.m(1)  # L66


# 5. not isinstance + continue in a loop
def c05(items):
    for _ in items:
        x = A()
        if cond():
            x = B()
        if not isinstance(x, A):
            continue
        x.m(1)  # L77


# 6. not isinstance + sys.exit()
def c06():
    x = A()
    if cond():
        x = B()
    if not isinstance(x, A):
        sys.exit(1)
    x.m(1)  # L87


# 7. not isinstance + NoReturn function
def c07():
    x = A()
    if cond():
        x = B()
    if not isinstance(x, A):
        die()
    x.m(1)  # L97


# 8. type(x) is A
def c08():
    x = A()
    if cond():
        x = B()
    if type(x) is A:
        x.m(1)  # L106


# 9. type(x) == A
def c09():
    x = A()
    if cond():
        x = B()
    if type(x) == A:
        x.m(1)  # L115


# 10. match class pattern
def c10():
    x = A()
    if cond():
        x = B()
    match x:
        case A():
            x.m(1)  # L125
        case B():
            x.m()  # L127


# 11. match class pattern with capture
def c11():
    x = A()
    if cond():
        x = B()
    match x:
        case A() as y:
            y.m()  # L137 probe: OLS01007 if y is A


# 12. TypeGuard
def c12():
    x = A()
    if cond():
        x = B()
    if is_a(x):
        x.m(1)  # L146


# 13. TypeIs
def c13():
    x = A()
    if cond():
        x = B()
    if is_a2(x):
        x.m(1)  # L155


# 14. hasattr / callable (pyright: no narrowing between classes) - info only
def c14():
    x = A()
    if cond():
        x = B()
    if hasattr(x, "zzz"):
        x.m(1)  # L164


# 15. reassignment in both branches: after if
def c15():
    if cond():
        x = A()
    else:
        x = B()
    x.m()  # L173 expect OLS01009


# 16. branch that raises: after it only A
def c16():
    x = A()
    if cond():
        x = B()
        raise ValueError()
    x.m()  # L182 expect OLS01007 (A only)


# 17. branch that ends with sys.exit
def c17():
    x = A()
    if cond():
        x = B()
        sys.exit(1)
    x.m()  # L191 A only -> OLS01007; if B leaks -> OLS01009


# 18. branch that ends with NoReturn call
def c18():
    x = A()
    if cond():
        x = B()
        die()
    x.m()  # L200


# 19. branch that ends with continue (inside loop)
def c19(items):
    for _ in items:
        x = A()
        if cond():
            x = B()
            continue
        x.m()  # L210 A only -> OLS01007


# 20. while True with break: after loop only the break path
def c20():
    x = B()
    while True:
        x = A()
        break
    x.m()  # L219 A only -> OLS01007; B leaks -> OLS01009


# 21. while True without break that returns
def c21():
    x = B()
    while True:
        x = A()
        if cond():
            break
    x.m()  # L229


# 22. try/except: e type
def c22():
    try:
        pass
    except ValueError as e:
        e.with_traceback()  # L237 probe: OLS01007 if e is ValueError; silent = e unknown


# 23. try/except tuple
def c23():
    try:
        pass
    except (ValueError, KeyError) as e:
        e.with_traceback()  # L245


# 24. except*
def c24():
    try:
        pass
    except* ValueError as eg:
        eg.with_traceback()  # L253


# 25. try assigns, except assigns
def c25():
    try:
        x = A()
    except Exception:
        x = B()
    x.m()  # L262 A|B -> OLS01009


# 26. try assigns, except returns
def c26():
    x = B()
    try:
        x = A()
    except Exception:
        return
    x.m()  # L272 only A (the except returns): OLS01007 is right


# 27. walrus
def c27():
    if (y := A()) is not None:
        y.m()  # L278 probe OLS01007
    y.m()  # L279 probe


# 28. x is None / is not None with optional
def c28():
    x = None
    if cond():
        x = A()
    if x is None:
        return
    x.m()  # L289 probe: OLS01007 (A only, None has no m)


# 29. `x is not None and x.m()`
def c29():
    x = None
    if cond():
        x = A()
    return x is not None and x.m()  # L297 probe


# 30. global
G = A()


def c30():
    global G
    G = B()


def c30b():
    G.m()  # L310 A at module level; B from global assignment


# 31. nonlocal
def c31():
    x = A()

    def inner():
        nonlocal x
        x = B()
    inner()
    x.m()  # L321


# 32. lambda/closure capture of a later reassigned name
def c32():
    x = A()
    f = lambda: x.m()  # L327 probe
    x = B()
    return f


# 33. del
def c33():
    x = A()
    del x
    x = B()
    x.m(1)  # L337 B only -> OLS01007


# 34. for loop variable after loop
def c34():
    x = B()
    for x in [A()]:
        pass
    x.m()  # L345 A|B at run time (empty iterable keeps B); server: A only


# 35. unreachable code after return
def c35():
    return 1
    A().m()  # L351 unreachable: pyright reports nothing here


# 36. unreachable code after raise
def c36():
    raise ValueError()
    A().m()  # L357


# 37. unreachable after sys.exit
def c37():
    sys.exit(0)
    A().m()  # L363


# 38. isinstance narrows away from a more specific subclass
class Base:
    def m(self):
        return 1


class Sub(Base):
    def m(self, a):
        return a


def c38(s: Sub):
    if isinstance(s, Base):
        s.m(1)  # L379 pyright keeps Sub -> silent; narrowing to Base -> OLS01007 (false)


# 39. attribute narrowing
class Holder:
    def __init__(self):
        self.v = A()

    def set_b(self):
        self.v = B()

    def use(self):
        if isinstance(self.v, A):
            self.v.m(1)  # L392


# 40. isinstance on a call result narrows nothing (pyright neither): A|B honest
def mk():
    if cond():
        return A()
    return B()


def c40():
    if isinstance(mk(), A):
        pass
    v = mk()
    v.m()  # L406 A|B -> OLS01009


# 41. negative narrowing in else: x is A|B, else of isinstance(x, B) -> A
def c41():
    x = A()
    if cond():
        x = B()
    if isinstance(x, B):
        pass
    else:
        x.m(1)  # L417 pyright: A -> silent; server: A|B -> OLS01009


# 42. elif chain of isinstance with fallback
def c42():
    x = A()
    if cond():
        x = B()
    if isinstance(x, B):
        return
    x.m(1)  # L427 negative narrowing -> A


# 43. assert not isinstance
def c43():
    x = A()
    if cond():
        x = B()
    assert not isinstance(x, B)
    x.m(1)  # L436
