//! Unit tests for the native `typing` port: the `def` argument binder, plus
//! interpreter-level checks the CPython parity fixture cannot pin by itself
//! (per-interpreter overload registries, re-imported module generations,
//! the hidden helper names, and the runtime adapters for `NamedTuple` /
//! `TypedDict` and `|`).

use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::args::{CAST, FORWARD_REF_INIT, NAMEDTUPLE, Sig, bind};

fn run(interp: &mut Interpreter, src: &str) {
    if let Err(err) = interp.exec_source(src, None, None) {
        panic!("typing unit test failed: {err:?}\n{src}");
    }
}

fn truthy(interp: &mut Interpreter, name: &str) -> bool {
    match interp.lookup_name(name).unwrap() {
        Some(value) => value.truthy_raw(),
        None => panic!("{name} is not defined"),
    }
}

fn positional(count: usize) -> Vec<ExpandedCallArg> {
    (0..count)
        .map(|n| ExpandedCallArg {
            name: None,
            value: Value::int(n as i64),
        })
        .collect()
}

fn keyword(name: &str) -> ExpandedCallArg {
    ExpandedCallArg {
        name: Some(name.to_string()),
        value: Value::none(),
    }
}

fn bind_error(sig: &Sig, args: &[ExpandedCallArg]) -> String {
    match bind(sig, args) {
        Ok(_) => panic!("{} bound {} arguments", sig.qualname, args.len()),
        Err(err) => format!("{err}"),
    }
}

#[test]
fn binder_reports_cpython_def_errors() {
    assert!(
        bind_error(&CAST, &positional(1))
            .contains("cast() missing 1 required positional argument: 'val'")
    );
    assert!(
        bind_error(&CAST, &positional(3))
            .contains("cast() takes 2 positional arguments but 3 were given")
    );
    assert!(
        bind_error(&FORWARD_REF_INIT, &[keyword("arg"), keyword("arg")])
            .contains("ForwardRef.__init__() got multiple values for argument 'arg'")
    );
    // `NamedTuple(typename, fields=None, /, **kwargs)`: positional-only names
    // passed by keyword land in `**kwargs`.
    let mut bound = bind(&NAMEDTUPLE, &[positional(1).remove(0), keyword("typename")])
        .expect("typename as a field name binds");
    assert_eq!(bound.var_kw.len(), 1);
    assert!(bound.take(1).is_none());
}

#[test]
fn overload_registry_keys_on_module_qualname_and_line() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from typing import overload, get_overloads, clear_overloads\n\
         def make():\n    \
             @overload\n    \
             def f(x: int) -> int: ...\n    \
             def f(x):\n        return x\n    \
             return f\n\
         first = make()\n\
         second = make()\n\
         # The same definition line replaces its entry (CPython's\n\
         # `{module: {qualname: {firstlineno: func}}}`).\n\
         same_line = len(get_overloads(second))\n\
         @overload\n\
         def g(x: int) -> int: ...\n\
         @overload\n\
         def g(x: str) -> str: ...\n\
         def g(x):\n    return x\n\
         two = len(get_overloads(g))\n\
         clear_overloads()\n\
         cleared = len(get_overloads(g))\n",
    );
    assert_eq!(
        interp.lookup_name("same_line").unwrap(),
        Some(Value::int(1))
    );
    assert_eq!(interp.lookup_name("two").unwrap(), Some(Value::int(2)));
    assert_eq!(interp.lookup_name("cleared").unwrap(), Some(Value::int(0)));
}

#[test]
fn reimport_builds_fresh_native_classes() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "import sys, typing\n\
         old = typing\n\
         del sys.modules['typing']\n\
         import typing as new\n\
         fresh = (old.ForwardRef is not new.ForwardRef\n\
                  and old.NewType is not new.NewType\n\
                  and old.Self is not new.Self\n\
                  and old.Any is not new.Any\n\
                  and old.Generic is new.Generic)\n\
         old_forms = (repr(old.Self) == 'typing.Self'\n\
                      and repr(old.Required[int]) == 'typing.Required[int]'\n\
                      and repr(old.Annotated[int, 1]) == 'typing.Annotated[int, 1]'\n\
                      and old.get_origin(old.Annotated[int, 1]) is old.Annotated)\n\
         class P(old.NamedTuple):\n    x: int\n\
         class M(old.TypedDict):\n    a: int\n\
         markers = P(1).x == 1 and M(a=2) == {'a': 2} and new.is_typeddict(M)\n",
    );
    assert!(truthy(&mut interp, "fresh"));
    assert!(truthy(&mut interp, "old_forms"));
    assert!(truthy(&mut interp, "markers"));
}

#[test]
fn registry_only_names_are_hidden() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "import typing\n\
         hidden = [n for n in dir(typing) if '.' in n or n.endswith('_cgi')\n\
                   or n in ('_AbstractMethod', '_namedtuple_functional',\n\
                            '_build_typeddict_class', '_DataclassTransformDecorator')]\n\
         ok = hidden == [] and typing._SpecialForm.__name__ == '_SpecialForm'\n",
    );
    assert!(truthy(&mut interp, "ok"));
}

#[test]
fn union_operator_covers_alias_values() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "import typing\n\
         from typing import List, Literal, Optional, Union\n\
         ok = (List[int] | None == Optional[List[int]]\n\
               and None | List[int] == Optional[List[int]]\n\
               and (Literal[1] | Literal[2]).__args__ == (Literal[1], Literal[2])\n\
               and typing.get_args(list[int] | None) == (list[int], type(None))\n\
               and (typing.List | int) == Union[typing.List, int])\n",
    );
    assert!(truthy(&mut interp, "ok"));
}

#[test]
fn protocol_bookkeeping_matches_cpython() {
    let mut interp = Interpreter::default();
    run(
        &mut interp,
        "from typing import Protocol, runtime_checkable\n\
         class P(Protocol):\n    def m(self): ...\n\
         class C(P):\n    def m(self):\n        return 1\n\
         try:\n    P()\n    refused = False\nexcept TypeError:\n    refused = True\n\
         ok = (refused and C().m() == 1 and P._is_protocol and not C._is_protocol\n\
               and P.__protocol_attrs__ == {'m'} and not P._is_runtime_protocol\n\
               and runtime_checkable(P)._is_runtime_protocol)\n",
    );
    assert!(truthy(&mut interp, "ok"));
}
