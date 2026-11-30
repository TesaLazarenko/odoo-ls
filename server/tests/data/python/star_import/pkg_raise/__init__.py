# The shape of numpy's `__init__`: `msg` is only assigned in branches that raise, so at the end of the module the name
# exists but has no value.
try:
    SETUP
except NameError:
    SETUP = False

if SETUP:
    print("setup")
else:
    try:
        import not_a_module_xyz
    except ImportError as e:
        if isinstance(e, ModuleNotFoundError):
            msg = "missing"
            raise ImportError(msg) from e
        raise

    value = 1
