from .alias_const import AliasFoo as AliasAl


def in_b():
    return AliasAl()


from .alias_const import alias_func as alias_cal
