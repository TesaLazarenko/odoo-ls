# Guards of the OLS01009 check: a call that fits some definitions only stays reported when the
# definitions are not a subclass chain of one datetime/date pair.


# (a) two unrelated mixins: `f` of one takes an argument, `f` of the other none
class M1:
    def f(self, x):
        return x


class M2:
    def f(self):
        return 1


class R(M1, M2):
    pass


def pure_diamond(r: R):
    return r.f(1)  # wrong


# (b) a union of a class and its subclass that overrides `f` with another signature
class A:
    def f(self, x):
        return x


class B(A):
    def f(self):
        return 1


def mixed_receiver(c):
    x = A() if c else B()
    return x.f(1)  # wrong
