class Probe:
    """Probe: P.m() takes 1 positional argument; P.m(1) -> OLS01007 if the type is known."""
    def m(self):
        return 1


p = Probe()
p.m(1)  # baseline: OLS01007 expected
Probe(1, 2)  # constructor arguments: TypeError in Python
