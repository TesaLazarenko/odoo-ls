known_value = 1


def __getattr__(name):
    # PEP 562: the other names of the module
    return name.upper()
