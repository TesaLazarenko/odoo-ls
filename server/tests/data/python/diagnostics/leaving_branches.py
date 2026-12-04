from contextlib import suppress


class A:
    def one(self, a): ...


class B:
    def one(self): ...


def handler():
    try:
        x = A()
    except KeyError:
        x = B()
        return
    x.one(1)
    x.one()  # OLS01007


def handler_stays():
    try:
        x = A()
    except KeyError:
        x = B()
    x.one(1)  # OLS01009
    x.one(1, 2)  # OLS01007


def orelse():
    x = B()
    try:
        pass
    except KeyError:
        x = A()
    else:
        x = A()
    x.one(1)
    x.one()  # OLS01007


def orelse_leaves(flag):
    x = A()
    try:
        x = A()
    except KeyError:
        x = B()
    else:
        return 1
    x.one()
    x.one(1)  # OLS01007


def body_leaves():
    x = A()
    try:
        return x.one(1)
    except KeyError:
        x = B()
    x.one()
    x.one(1)  # OLS01007


def all_leave():
    x = A()
    try:
        return 1
    except KeyError:
        raise
    x.one(1)
    return x


def cleanup():
    x = A()
    try:
        x = A()
    except KeyError:
        x = B()
        return
    finally:
        x.one(1, 2)  # OLS01007
    x.one(1)


def matched(v):
    x = A()
    match v:
        case 1:
            x = B()
            return
        case 2:
            x = A()
    x.one(1)
    x.one()  # OLS01007


def wildcard(v):
    x = B()
    match v:
        case 1:
            x = A()
        case _:
            x = A()
    x.one(1)
    x.one()  # OLS01007


def named_wildcard(v):
    x = B()
    match v:
        case 1:
            x = A()
        case other:
            x = A()
    x.one(1)


def guarded(v):
    x = B()
    match v:
        case 1:
            x = A()
        case _ if v > 2:
            x = A()
    x.one(1)  # OLS01009


def pattern_as(v):
    x = B()
    match v:
        case int() as i:
            x = A()
        case str() as s:
            x = A()
    x.one(1)  # OLS01009


def all_cases_leave(v):
    x = A()
    match v:
        case 1:
            return 1
        case _:
            raise ValueError
    return x


def asserted(v):
    x = A()
    if v:
        x = B()
        assert False, "no"
    x.one(1)
    x.one()  # OLS01007


def in_loop(vs):
    x = A()
    for v in vs:
        try:
            x = A()
        except KeyError:
            x = B()
            continue
        x.one(1)
        x.one()  # OLS01007


class Context(B):
    def __enter__(self) -> "B": ...
    def __exit__(self, *args): ...


# what a `finally` binds
def bound_in_finally(arg):
    x = A()
    try:
        arg()
    except KeyError:
        return
    finally:
        with Context() as x:
            pass
    x.one()


# a `finally` is reached by the ways that leave too, the code after it only by those that go on
def finally_of_continue(c, it):
    for i in it:
        x = A()
        try:
            if c(i):
                x = B()
                continue
        finally:
            x.one(1)  # OLS01009
        x.one(1)


def finally_that_binds(c):
    x = A()
    done = False
    try:
        if c(1):
            x = B()
            return 1
    finally:
        done = True
        x.one(1)  # OLS01009
    x.one(1)
    return done


def wildcard_as(v):
    x = A()
    match v:
        case int():
            x = B()
        case _ as z:
            x = B()
    x.one()


def wildcard_or(v):
    x = A()
    match v:
        case 1:
            x = B()
        case int() | _:
            x = B()
    x.one()


# an exception of the body may be suppressed before it leaves
def suppressed(v, d):
    x = A()
    match v:
        case 1:
            with suppress(KeyError):
                x = B()
                return d['a']
        case _:
            with suppress(KeyError):
                x = B()
                return d['b']
    x.one()
