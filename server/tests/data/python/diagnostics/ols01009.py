def b(*args):
    pass

b(6, d=5, e=5) #OLS01008

def a():
    pass

a()

def b(*args):
    pass

b(5)
b(5, d=5) #OLS01008
b(6, d=5, e=5) #OLS01008

if intput():  # OLS01018
    def c(x, y):
        pass
else:
    def c(x):
        pass

c(5) #OLS01009


if intput():  # OLS01018
    def d(x, y):
        pass
else:
    def d(x, *args):
        pass

d(5) #OLS01009
d(x=1, y=2) #OLS01009
d(1, 2)

# A value of a union: at run time it is of one of the types, so a call is wrong only if it fits none
class Rsa:
    def sign(self, data, padding, algorithm):
        return b""


class Ec:
    def sign(self, data, algorithm):
        return b""


def key_of() -> Rsa | Ec: ...


key = key_of()
key.sign(b"", 1, 2)
key.sign(b"", 1)
key.sign(b"") #OLS01007


def param_union(k: Rsa | Ec):
    k.sign(b"", 1, 2)
    k.sign() #OLS01007
    if isinstance(k, Ec):
        k.sign(b"", 1, 2) #OLS01007


from typing import Any


def open_union(k: Rsa | Any):
    k.sign()
