"""A `__doc__` slot is allowed unless the class body sets `__doc__` (#4343)."""


class NoDoc:
    __slots__ = ("__doc__", "x")


obj = NoDoc()
obj.__doc__ = "instance doc"
obj.x = 1
print(obj.__doc__, obj.x, type(NoDoc.__doc__).__name__)

for label, body in (
    ("docstring", '"doc"\n    __slots__ = ("__doc__",)'),
    ("other slot", 'x = 1\n    __slots__ = ("x",)'),
):
    try:
        exec(f"class Bad:\n    {body}")
    except ValueError as error:
        print(label, error)
