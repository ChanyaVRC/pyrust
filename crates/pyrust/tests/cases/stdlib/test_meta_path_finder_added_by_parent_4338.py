"""A finder appended to sys.meta_path while the parent package imports serves its children (#4338).

Mirrors six.moves / setuptools.extern / pkg_resources.extern: the parent's own
import installs the finder that resolves `parent.child`.
"""

import importlib.abc
import importlib.machinery
import os
import sys
import tempfile

with tempfile.TemporaryDirectory() as tmp:
    sub = os.path.join(tmp, "w7bpkg4338", "sub")
    os.makedirs(sub)
    open(os.path.join(tmp, "w7bpkg4338", "__init__.py"), "w").close()
    with open(os.path.join(sub, "__init__.py"), "w") as f:
        f.write(
            "import importlib.abc, importlib.machinery, sys\n"
            "class _Loader(importlib.abc.Loader):\n"
            "    def create_module(self, spec):\n"
            "        return None\n"
            "    def exec_module(self, module):\n"
            "        module.VALUE = 'dynamic:' + module.__name__\n"
            "class _Finder(importlib.abc.MetaPathFinder):\n"
            "    def find_spec(self, name, path, target=None):\n"
            "        if name == __name__ + '.child':\n"
            "            return importlib.machinery.ModuleSpec(name, _Loader())\n"
            "        return None\n"
            "sys.meta_path.append(_Finder())\n"
        )
    sys.path.insert(0, tmp)
    before = len(sys.meta_path)
    try:
        from w7bpkg4338.sub.child import VALUE

        print(VALUE)
        print(len(sys.meta_path) - before)
        print(sys.modules["w7bpkg4338.sub.child"].__spec__.name)
    finally:
        sys.path.remove(tmp)
        for key in [k for k in sys.modules if k.startswith("w7bpkg4338")]:
            del sys.modules[key]
        del sys.meta_path[before:]
