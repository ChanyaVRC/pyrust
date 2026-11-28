// `enum` — 100% native-Rust implementation of CPython 3.12.3's `Lib/enum.py`
// (issue #3501); there is no Python-source injection.  Included into
// `pub mod enum_mod { … }` declared by `pyrust_builtin_modules!` in
// `builtin_modules/mod.rs` (Python-level name `enum`; the Rust ident cannot be
// `enum`, a keyword, so the focused files live under `bodies/enum/`).
//
// Python-visible functions and classes are declared here; each domain is
// implemented in its own file:
//
// - `support`: Python-protocol helpers and CPython `def` argument binding;
// - `state`: the classes and sentinels `Lib/enum.py` reads from its globals;
// - `enum_dict`: `_EnumDict` (the class-body namespace) and the name
//   predicates (`_is_dunder`, `_is_sunder`, `_is_private`, `_is_descriptor`);
// - `members`: `auto` / `member` / `nonmember`, `enum.property`,
//   `_proto_member.__set_name__` (member creation), and the `Enum` /
//   `StrEnum` instance protocol;
// - `metaclass`: `EnumType` (`__prepare__`, `__new__`, `__call__`, the
//   container protocol, `_create_`, `_convert_`, the mixin helpers);
// - `flag`: `Flag` boundaries, bitwise operators, iteration, and `bin()`;
// - `decorators`: `unique`, `verify`, `global_enum`, `_simple_enum`,
//   `_test_simple_enum`, `_old_convert_`;
// - `bootstrap`: builds `Enum` … `EnumCheck` through the native metaclass and
//   lays the namespace out like CPython's;
// - `docs`: class docstrings generated from CPython.
//
// Reference: <https://docs.python.org/3.12/library/enum.html>

use std::cell::RefCell;
use std::rc::Rc;

use num_traits::{ToPrimitive, Zero};

use crate::ast::BinaryOp;
use crate::error::{PyError, Result};
use crate::interpreter::{
    ExpandedCallArg, Interpreter, ProviderIterator, c3_linearize_classes, class_is_subclass_of,
    invoke_class_method, is_stop_iteration_error, key_ref_to_value, lookup_class_attr,
    lookup_exc_class, make_iterator, primitive_class_by_name, render_value_repr, value_class,
    value_type_name_str,
};
use crate::value::{
    InstanceAttrs, PyBigInt, PyClass, PyDict, PyInstance, PyModule, Value, ValueKind,
};
use pyrust_derive::pyrust_module;

include!("enum/docs.rs");
include!("enum/support.rs");
include!("enum/state.rs");
include!("enum/enum_dict.rs");
include!("enum/members.rs");
include!("enum/metaclass.rs");
include!("enum/flag.rs");
include!("enum/decorators.rs");
include!("enum/bootstrap.rs");

pyrust_module! {
    // ── module functions ─────────────────────────────────────────────────────

    #[py_name = "_is_descriptor"]
    fn is_descriptor_py(args) -> Result<Value> {
        is_descriptor_fn(_interp, args)
    }

    #[py_name = "_is_dunder"]
    fn is_dunder_py(args) -> Result<Value> {
        is_dunder_fn(_interp, args)
    }

    #[py_name = "_is_sunder"]
    fn is_sunder_py(args) -> Result<Value> {
        is_sunder_fn(_interp, args)
    }

    #[py_name = "_is_internal_class"]
    fn is_internal_class_py(args) -> Result<Value> {
        is_internal_class_fn(_interp, args)
    }

    #[py_name = "_is_private"]
    fn is_private_py(args) -> Result<Value> {
        is_private_fn(_interp, args)
    }

    #[py_name = "_is_single_bit"]
    fn is_single_bit_py(args) -> Result<Value> {
        is_single_bit_fn(_interp, args)
    }

    #[py_name = "_make_class_unpicklable"]
    fn make_class_unpicklable_py(args) -> Result<Value> {
        make_class_unpicklable_fn(_interp, args)
    }

    #[py_name = "_make_class_unpicklable._break_on_call_reduce"]
    fn break_on_call_reduce_py(args) -> Result<Value> {
        break_on_call_reduce(_interp, args)
    }

    #[py_name = "_iter_bits_lsb"]
    fn iter_bits_lsb_py(args) -> Result<Value> {
        iter_bits_lsb_fn(_interp, args)
    }

    /// Return a list of all power-of-two integers contained in `value`.
    #[py_name = "show_flag_values"]
    fn show_flag_values_py(args) -> Result<Value> {
        show_flag_values(_interp, args)
    }

    #[py_name = "bin"]
    fn bin_py(args) -> Result<Value> {
        bin_fn(_interp, args)
    }

    #[py_name = "_dedent"]
    fn dedent_py(args) -> Result<Value> {
        dedent(_interp, args)
    }

    #[py_name = "_high_bit"]
    fn high_bit_py(args) -> Result<Value> {
        high_bit_fn(_interp, args)
    }

    #[py_name = "unique"]
    fn unique_py(args) -> Result<Value> {
        unique(_interp, args)
    }

    #[py_name = "global_enum"]
    fn global_enum_py(args) -> Result<Value> {
        global_enum(_interp, args)
    }

    #[py_name = "_simple_enum"]
    fn simple_enum_py(args) -> Result<Value> {
        simple_enum(_interp, args)
    }

    #[py_name = "_test_simple_enum"]
    fn test_simple_enum_py(args) -> Result<Value> {
        test_simple_enum(_interp, args)
    }

    #[py_name = "_old_convert_"]
    fn old_convert_py(args) -> Result<Value> {
        old_convert(_interp, args)
    }

    // Module functions CPython assigns as class attributes; the dotted
    // registrations make them bind as methods (see `bootstrap::named_function`).

    #[py_name = "_module.pickle_by_global_name"]
    fn pickle_by_global_name_py(args) -> Result<Value> {
        pickle_by_global_name(_interp, args)
    }

    #[py_name = "_module.pickle_by_enum_name"]
    fn pickle_by_enum_name_py(args) -> Result<Value> {
        pickle_by_enum_name(_interp, args)
    }

    #[py_name = "_module._dataclass_repr"]
    fn dataclass_repr_py(args) -> Result<Value> {
        dataclass_repr(_interp, args)
    }

    #[py_name = "_module.global_enum_repr"]
    fn global_enum_repr_py(args) -> Result<Value> {
        global_enum_repr(_interp, args)
    }

    #[py_name = "_module.global_flag_repr"]
    fn global_flag_repr_py(args) -> Result<Value> {
        global_flag_repr(_interp, args)
    }

    #[py_name = "_module.global_str"]
    fn global_str_py(args) -> Result<Value> {
        global_str(_interp, args)
    }

    // ── Enum / StrEnum / Flag methods (installed by `bootstrap`) ─────────────

    #[py_name = "Enum.__signature__"]
    fn enum_signature_py(args) -> Result<Value> {
        enum_signature(_interp, args)
    }

    #[py_name = "Enum.__new__"]
    fn enum_new_py(args) -> Result<Value> {
        enum_new(_interp, args)
    }

    #[py_name = "Enum.__init__"]
    fn enum_init_py(args) -> Result<Value> {
        enum_init(_interp, args)
    }

    #[py_name = "Enum._generate_next_value_"]
    fn enum_generate_next_value_py(args) -> Result<Value> {
        enum_generate_next_value(_interp, args)
    }

    #[py_name = "Enum._missing_"]
    fn enum_missing_py(args) -> Result<Value> {
        enum_missing(_interp, args)
    }

    #[py_name = "Enum.__repr__"]
    fn enum_repr_py(args) -> Result<Value> {
        enum_repr(_interp, args)
    }

    #[py_name = "Enum.__str__"]
    fn enum_str_py(args) -> Result<Value> {
        enum_str(_interp, args)
    }

    #[py_name = "Enum.__dir__"]
    fn enum_dir_py(args) -> Result<Value> {
        enum_dir(_interp, args)
    }

    #[py_name = "Enum.__format__"]
    fn enum_format_py(args) -> Result<Value> {
        enum_format(_interp, args)
    }

    #[py_name = "Enum.__hash__"]
    fn enum_hash_py(args) -> Result<Value> {
        enum_hash(_interp, args)
    }

    #[py_name = "Enum.__reduce_ex__"]
    fn enum_reduce_ex_py(args) -> Result<Value> {
        enum_reduce_ex(_interp, args)
    }

    #[py_name = "Enum.__deepcopy__"]
    fn enum_deepcopy_py(args) -> Result<Value> {
        enum_deepcopy(_interp, args)
    }

    #[py_name = "Enum.__copy__"]
    fn enum_copy_py(args) -> Result<Value> {
        enum_copy(_interp, args)
    }

    #[py_name = "Enum.name"]
    fn enum_name_py(args) -> Result<Value> {
        enum_name(_interp, args)
    }

    #[py_name = "Enum.value"]
    fn enum_value_py(args) -> Result<Value> {
        enum_value(_interp, args)
    }

    #[py_name = "StrEnum.__new__"]
    fn str_enum_new_py(args) -> Result<Value> {
        str_enum_new(_interp, args)
    }

    #[py_name = "StrEnum._generate_next_value_"]
    fn str_enum_generate_next_value_py(args) -> Result<Value> {
        str_enum_generate_next_value(_interp, args)
    }

    #[py_name = "Flag._generate_next_value_"]
    fn flag_generate_next_value_py(args) -> Result<Value> {
        flag_generate_next_value(_interp, args)
    }

    #[py_name = "Flag._iter_member_by_value_"]
    fn flag_iter_member_by_value_py(args) -> Result<Value> {
        flag_iter_member_by_value(_interp, args)
    }

    #[py_name = "Flag._iter_member_by_def_"]
    fn flag_iter_member_by_def_py(args) -> Result<Value> {
        flag_iter_member_by_def(_interp, args)
    }

    #[py_name = "Flag._missing_"]
    fn flag_missing_py(args) -> Result<Value> {
        flag_missing(_interp, args)
    }

    #[py_name = "Flag.__contains__"]
    fn flag_contains_py(args) -> Result<Value> {
        flag_contains(_interp, args)
    }

    #[py_name = "Flag.__iter__"]
    fn flag_iter_py(args) -> Result<Value> {
        flag_iter(_interp, args)
    }

    #[py_name = "Flag.__len__"]
    fn flag_len_py(args) -> Result<Value> {
        flag_len(_interp, args)
    }

    #[py_name = "Flag.__repr__"]
    fn flag_repr_py(args) -> Result<Value> {
        flag_repr(_interp, args)
    }

    #[py_name = "Flag.__str__"]
    fn flag_str_py(args) -> Result<Value> {
        flag_str(_interp, args)
    }

    #[py_name = "Flag.__bool__"]
    fn flag_bool_py(args) -> Result<Value> {
        flag_bool(_interp, args)
    }

    #[py_name = "Flag._get_value"]
    fn flag_get_value_py(args) -> Result<Value> {
        flag_get_value(_interp, args)
    }

    #[py_name = "Flag.__or__"]
    fn flag_or_py(args) -> Result<Value> {
        flag_or(_interp, args)
    }

    #[py_name = "Flag.__and__"]
    fn flag_and_py(args) -> Result<Value> {
        flag_and(_interp, args)
    }

    #[py_name = "Flag.__xor__"]
    fn flag_xor_py(args) -> Result<Value> {
        flag_xor(_interp, args)
    }

    #[py_name = "Flag.__invert__"]
    fn flag_invert_py(args) -> Result<Value> {
        flag_invert(_interp, args)
    }

    // ── classes ──────────────────────────────────────────────────────────────

    class nonmember {
        constants {
            "__doc__" => Value::string(NONMEMBER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            init_value_holder(_interp, args, "nonmember.__init__")
        }
    }

    class member {
        constants {
            "__doc__" => Value::string(MEMBER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            init_value_holder(_interp, args, "member.__init__")
        }
    }

    class _not_given {
        fn __repr__(_args) -> Result<Value> {
            Ok(Value::string("<not given>"))
        }
    }

    class _auto_null {
        fn __repr__(_args) -> Result<Value> {
            Ok(Value::string("_auto_null"))
        }
    }

    class auto {
        constants {
            "__doc__" => Value::string(AUTO_DOC),
        }

        fn __init__(args) -> Result<Value> {
            auto_init(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            auto_repr(_interp, args)
        }
    }

    class property {
        constants {
            "__doc__" => Value::string(PROPERTY_DOC),
            "member" => Value::none(),
            "_attr_type" => Value::none(),
            "_cls_type" => Value::none(),
        }

        fn __get__(args) -> Result<Value> {
            property_get(_interp, args)
        }

        fn __set__(args) -> Result<Value> {
            property_set(_interp, args)
        }

        fn __delete__(args) -> Result<Value> {
            property_delete(_interp, args)
        }

        fn __set_name__(args) -> Result<Value> {
            property_set_name(_interp, args)
        }
    }

    class _proto_member {
        constants {
            "__doc__" => Value::string(PROTO_MEMBER_DOC),
        }

        fn __init__(args) -> Result<Value> {
            init_value_holder(_interp, args, "_proto_member.__init__")
        }

        fn __set_name__(args) -> Result<Value> {
            proto_member_set_name(_interp, args)
        }
    }

    class _EnumDict("dict") {
        constants {
            "__doc__" => Value::string(ENUM_DICT_DOC),
        }

        fn __init__(args) -> Result<Value> {
            enum_dict_init(args)
        }

        fn __setitem__(args) -> Result<Value> {
            const SIG: Sig = sig("_EnumDict.__setitem__", &["self", "key", "value"], 0);
            let mut bound = bind(_interp, &SIG, args)?;
            let this = bound.take_or_none(0);
            let key = bound.take_or_none(1);
            let value = bound.take_or_none(2);
            enum_dict_setitem(_interp, &this, key, value)?;
            Ok(Value::none())
        }

        fn update(args) -> Result<Value> {
            enum_dict_update(_interp, args)
        }
    }

    class EnumType("type") {
        constants {
            "__doc__" => Value::string(ENUM_TYPE_DOC),
        }

        #[classmethod]
        fn __prepare__(args) -> Result<Value> {
            enum_type_prepare(_interp, args)
        }

        fn __new__(args) -> Result<Value> {
            enum_type_new(_interp, args)
        }

        fn __bool__(args) -> Result<Value> {
            enum_type_bool(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            enum_type_call(_interp, args)
        }

        fn __contains__(args) -> Result<Value> {
            enum_type_contains(_interp, args)
        }

        fn __delattr__(args) -> Result<Value> {
            enum_type_delattr(_interp, args)
        }

        fn __dir__(args) -> Result<Value> {
            enum_type_dir(_interp, args)
        }

        fn __getitem__(args) -> Result<Value> {
            enum_type_getitem(_interp, args)
        }

        fn __iter__(args) -> Result<Value> {
            enum_type_iter(_interp, args)
        }

        fn __len__(args) -> Result<Value> {
            enum_type_len(_interp, args)
        }

        #[getter("__members__")]
        fn get_members(args) -> Result<Value> {
            enum_type_members(_interp, args)
        }

        fn __repr__(args) -> Result<Value> {
            enum_type_repr(_interp, args)
        }

        fn __reversed__(args) -> Result<Value> {
            enum_type_reversed(_interp, args)
        }

        fn __setattr__(args) -> Result<Value> {
            enum_type_setattr(_interp, args)
        }

        fn _create_(args) -> Result<Value> {
            enum_type_create(_interp, args)
        }

        fn _convert_(args) -> Result<Value> {
            enum_type_convert(_interp, args)
        }

        #[classmethod]
        fn _check_for_existing_members_(args) -> Result<Value> {
            enum_type_check_existing(_interp, args)
        }

        #[classmethod]
        fn _get_mixins_(args) -> Result<Value> {
            enum_type_get_mixins(_interp, args)
        }

        #[classmethod]
        fn _find_data_repr_(args) -> Result<Value> {
            enum_type_find_data_repr(_interp, args)
        }

        #[classmethod]
        fn _find_data_type_(args) -> Result<Value> {
            enum_type_find_data_type(_interp, args)
        }

        #[classmethod]
        fn _find_new_(args) -> Result<Value> {
            enum_type_find_new(_interp, args)
        }
    }

    class verify {
        constants {
            "__doc__" => Value::string(VERIFY_DOC),
        }

        fn __init__(args) -> Result<Value> {
            verify_init(_interp, args)
        }

        fn __call__(args) -> Result<Value> {
            verify_call(_interp, args)
        }
    }

    class _simple_enum_convert {
        fn __call__(args) -> Result<Value> {
            simple_enum_decorator_call(_interp, args)
        }
    }
}
