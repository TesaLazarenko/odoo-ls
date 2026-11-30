import os
import re


def greet(name: str, times=1, *rest, loud: bool = False, **extra):
    """Greets."""
    message = name * times
    if loud:
        message = message.upper()
    return message


class Greeter:
    def hello(self, who, punctuation="!"):
        return greet(who) + punctuation


greet("a", 2)
Greeter().hello("b", "?")
value = greet(
    "c",
    times=3,
)
