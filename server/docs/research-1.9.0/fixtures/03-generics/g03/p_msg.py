class A:
    def m(self, a, b=1): ...


def f():
    A().m(1, 2, 3, 4)
