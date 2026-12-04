from .alias_uses import AliasHolder


class AliasSub(AliasHolder):
    def ms(self):
        return self.AliasAl(), AliasSub.AliasAl


class AliasRebound:
    from .alias_b import alias_cal
    alias_cal = staticmethod(alias_cal)

    def mr(self):
        return self.alias_cal(1), AliasRebound.alias_cal(2)
