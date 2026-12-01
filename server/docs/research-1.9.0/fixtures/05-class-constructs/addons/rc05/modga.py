from .probe import Probe

__all__ = ["Probe", "lazy_value"]


def __getattr__(name):
    if name == "lazy_value":
        return Probe()
    raise AttributeError(name)
