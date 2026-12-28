"""Bound methods forward __code__, __globals__ and __closure__ to __func__ (#4338)."""


def make():
    cell = 7

    class K:
        def m(self):
            return cell

        @classmethod
        def c(cls):
            return cell

    return K


K = make()
k = K()
for label, bound in (("instance", k.m), ("classmethod", K.c)):
    func = bound.__func__
    print(
        label,
        bound.__code__ is func.__code__,
        bound.__globals__ is func.__globals__,
        bound.__closure__ is func.__closure__,
        bound.__closure__[0].cell_contents,
        bound.__code__.co_name,
        bound.__globals__["__name__"],
    )


class P:
    def n(self):
        pass


print(P().n.__code__.co_name, P().n.__globals__ is globals(), P().n.__closure__)
print(hasattr(P().n, "__code__"), hasattr(P().n, "__globals__"), hasattr(P().n, "__closure__"))
