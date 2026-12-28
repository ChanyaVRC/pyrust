"""vars(function) / vars(bound method) return the function's live __dict__ (#4338)."""


def f():
    pass


f.tag = 1
print(vars(f), vars(f) is f.__dict__)
vars(f)["extra"] = 2
print(f.extra, sorted(f.__dict__))


class A:
    def m(self):
        pass

    @staticmethod
    def s():
        pass

    @classmethod
    def c(cls):
        pass


A.m.mark = "x"
a = A()
print(vars(A.m), vars(a.m) is A.m.__dict__, vars(a.m))
print(vars(A.s), vars(A.c.__func__))
for obj in (lambda: 0, len, A.c, 3):
    try:
        print(vars(obj))
    except TypeError as e:
        print("TypeError", e)
