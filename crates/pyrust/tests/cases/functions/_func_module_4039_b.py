# Helper module for test_func_type_module_4039.py (#4039): rebinds
# `__name__` through module-scope stores, `global` stores and `del` while its
# globals mapping never escapes (no globals()/vars()/__dict__ use), so the
# memoized `MakeFunction` `__name__` capture must be invalidated through the
# fast-local / SyncModuleGlobal / StoreGlobal write paths.


def first():
    pass


def make():
    return lambda: 0


loop_fns = []
for i in range(4):
    if i == 1:
        __name__ = "loop_renamed_4039"
    elif i == 3:
        __name__ = "loop_renamed_again_4039"

    def loop_def():
        pass

    loop_fns.append(loop_def)
    loop_fns.append(lambda: i)

D_loop = type("D_loop", (), {})


def set_name(value):
    global __name__
    __name__ = value


def del_name():
    global __name__
    del __name__


set_name("store_global_1_4039")


def sg1():
    pass


set_name("store_global_2_4039")


def sg2():
    pass


D_sg2 = type("D_sg2", (), {})

del_name()


def after_global_del():
    pass


D_after_global_del = type("D_after_global_del", (), {})

__name__ = "module_store_4039"


def after_store():
    pass


del __name__


def after_del():
    pass


class AfterDel:
    def m(self):
        pass


D_after_del = type("D_after_del", (), {})

__name__ = "_func_module_4039_b"


def restored():
    pass
