from . import modga
from .modga import lazy_value       # PEP 562: works in Python
from .modga import *

modga.lazy_value                    # PEP 562
modga.lazy_value.m(1)               # probe __getattr__ return
lazy_value.m(1)                     # probe
