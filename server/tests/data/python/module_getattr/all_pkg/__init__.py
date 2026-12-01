import sys

__all__ = ["always"]
always = 1
newer = 2
older = 3
if sys.version_info >= (3, 0):
    __all__ += ["newer"]
if sys.version_info < (3, 0):
    __all__ += ["older"]
