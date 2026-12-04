class A:
    x = 1

    def one(self, a): ...


class Two:
    def __enter__(self) -> tuple[A, A]: ...

    def __exit__(self, *args): ...


def ma() -> Two: ...


def tup() -> tuple[A, ...]: ...


def targets(xs, c, z):
    with ma() as (p1, p2), ma() as p3:
        p1.one(1); p2.one(2); p3
    match xs:
        case [first, *rest] if first or rest:
            rest
        case {'a': va, **kw}:
            va; kw
        case A(x=aa) as whole:
            aa; whole
    a, b = tup()
    b.one(3)
    r = a if c else z
    return r


def gen[T: A](x: T, y: list[T] = []) -> T:
    return x


class Box[U](list[U]):
    def put(self, u: U) -> U:
        kept: list[U] = [u]
        return kept[0]


class Reg[M]:
    def other[N](self, a: M, b: N) -> tuple[M, N]: ...


class Holder:
    HKind = int

    def run[Q](self, q: Q, k: HKind) -> HKind:
        return k


class Outer[W]:
    OKind = int

    class Inner[V](list[tuple[V, OKind]]):
        def get(self) -> W: ...


type Pair = tuple[A, A]
type Maker[K] = list[K]


def make(p: Pair, m: Maker[int]) -> Pair:
    return p


class B: ...


class D: ...


def fin_break(it, c):
    for i in it:
        fb = A()
        try:
            if c:
                fb = B()
                raise ValueError()
            if i:
                break
        finally:
            print(1)
    return fb


def fin_continue(it, c):
    fc = A()
    for i in it:
        try:
            fc = B()
            if c():
                continue
            fc = None
        finally:
            print(1)
    return fc


def lam_loop(items):
    last = None
    for item in items:
        if last:
            sorted(items, key=lambda i: last.one(i))
        last = A()


def ternary_narrowing(nx):
    nx = D() if isinstance(nx, B) else A()
    return nx


def ternary_annotated(na):
    na: A = D() if isinstance(na, B) else A()
    return na


type Json = dict[str, Json] | None
type Fwd = list[LaterName]
type Dec[C: A] = list[C]
LaterName = A
StrTarget = A


class Boxed[V](dict["StrTarget", V]): ...


def first[Ts](items: 'list[Ts]') -> 'Ts':
    return items[0]


def loops(it, c):
    sx = A()
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    for i in it:
        try:
            sx = i
            if not sx:
                continue
        except Exception:
            continue
        finally:
            sy = sx
    return sx, sy
