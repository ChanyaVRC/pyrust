//! CPython 3.12.3's `Lib/dis.py` docstrings.

pub(super) const MODULE_DOC: &str = "Disassembler of Python byte code into mnemonics.";

pub(super) const INSTRUCTION_DOC: &str = r#"Details for a bytecode operation

       Defined fields:
         opname - human readable name for operation
         opcode - numeric code for operation
         arg - numeric argument to operation (if any), otherwise None
         argval - resolved arg value (if known), otherwise same as arg
         argrepr - human readable description of operation argument
         offset - start index of operation within bytecode sequence
         starts_line - line started by this opcode (if any), otherwise None
         is_jump_target - True if other code jumps to here, otherwise False
         positions - Optional dis.Positions object holding the span of source code
                     covered by this instruction
    "#;

pub(super) const BYTECODE_DOC: &str = r#"The bytecode operations of a piece of code

    Instantiate this with a function, method, other compiled object, string of
    code, or a code object (as returned by compile()).

    Iterating over this yields the bytecode operations as Instruction instances.
    "#;

/// `_Instruction.<field>.__doc__`.
pub(super) const INSTRUCTION_FIELD_DOCS: [(&str, &str); 9] = [
    ("opname", "Human readable name for operation"),
    ("opcode", "Numeric code for operation"),
    (
        "arg",
        "Numeric argument to operation (if any), otherwise None",
    ),
    (
        "argval",
        "Resolved arg value (if known), otherwise same as arg",
    ),
    (
        "argrepr",
        "Human readable description of operation argument",
    ),
    (
        "offset",
        "Start index of operation within bytecode sequence",
    ),
    (
        "starts_line",
        "Line started by this opcode (if any), otherwise None",
    ),
    (
        "is_jump_target",
        "True if other code jumps to here, otherwise False",
    ),
    (
        "positions",
        "dis.Positions object holding the span of source code covered by this instruction",
    ),
];

/// The docstring of a native `dis` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("dis.")?;
    Some(match name {
        "_try_compile" => Some(
            r#"Attempts to compile the given source, first as an expression and
       then as a statement if the first approach fails.

       Utility function to accept strings in functions that otherwise
       expect code objects
    "#,
        ),
        "dis" => Some(
            r#"Disassemble classes, methods, functions, and other compiled objects.

    With no argument, disassemble the last traceback.

    Compiled objects currently include generator objects, async generator
    objects, and coroutine objects, all of which store their code object
    in a special attribute.
    "#,
        ),
        "distb" => Some("Disassemble a traceback (default: last traceback)."),
        "pretty_flags" => Some("Return pretty representation of code flags."),
        "_get_code_object" => {
            Some("Helper to handle methods, compiled or raw code objects, and strings.")
        }
        "code_info" => Some("Formatted details of methods, functions, or code."),
        "show_code" => Some(
            r#"Print details of methods, functions, or code to *file*.

    If *file* is not provided, the output is printed on stdout.
    "#,
        ),
        "Instruction._disassemble" => Some(
            r#"Format instruction details for inclusion in disassembly output

        *lineno_width* sets the width of the line number field (0 omits it)
        *mark_as_current* inserts a '-->' marker arrow as part of the line
        *offset_width* sets the width of the instruction offset field
        "#,
        ),
        "get_instructions" => Some(
            r#"Iterator for the opcodes in methods, functions or code

    Generates a series of Instruction named tuples giving the details of
    each operations in the supplied code.

    If *first_line* is not None, it indicates the line number that should
    be reported for the first source line in the disassembled code.
    Otherwise, the source line information (if any) is taken directly from
    the disassembled code object.
    "#,
        ),
        "_get_const_value" => Some(
            r#"Helper to get the value of the const in a hasconst op.

       Returns the dereferenced constant if this is possible.
       Otherwise (if it is a LOAD_CONST and co_consts is not
       provided) returns the dis.UNKNOWN sentinel.
    "#,
        ),
        "_get_const_info" => Some(
            r#"Helper to get optional details about const references

       Returns the dereferenced constant and its repr if the value
       can be calculated.
       Otherwise returns the sentinel value dis.UNKNOWN for the value
       and an empty string for its repr.
    "#,
        ),
        "_get_name_info" => Some(
            r#"Helper to get optional details about named references

       Returns the dereferenced name as both value and repr if the name
       list is defined.
       Otherwise returns the sentinel value dis.UNKNOWN for the value
       and an empty string for its repr.
    "#,
        ),
        "_get_instructions_bytes" => Some(
            r#"Iterate over the instructions in a bytecode string.

    Generates a sequence of Instruction namedtuples giving the details of each
    opcode.  Additional information about the code's runtime environment
    (e.g. variable names, co_consts) can be specified using optional
    arguments.

    "#,
        ),
        "disassemble" => Some("Disassemble a code object."),
        "_disassemble_str" => Some("Compile the source string, then disassemble the code object."),
        "findlabels" => Some(
            r#"Detect all offsets in a byte code which are jump targets.

    Return the list of offsets.

    "#,
        ),
        "findlinestarts" => Some(
            r#"Find the offsets in a byte code which are start of lines in the source.

    Generate pairs (offset, lineno)
    "#,
        ),
        "_find_imports" => Some(
            r#"Find import statements in the code

    Generate triplets (name, level, fromlist) where
    name is the imported module and level, fromlist are
    the corresponding args to __import__.
    "#,
        ),
        "_find_store_names" => Some(
            r#"Find names of variables which are written in the code

    Generate sequence of strings
    "#,
        ),
        "Bytecode.from_traceback" => Some(" Construct a Bytecode from the given traceback "),
        "Bytecode.info" => Some("Return formatted information about the code object."),
        "Bytecode.dis" => Some("Return a formatted view of the bytecode operations."),
        "_deoptop"
        | "_get_code_array"
        | "_format_code_info"
        | "_parse_varint"
        | "_parse_exception_table"
        | "_is_backward_jump"
        | "_disassemble_recursive"
        | "_disassemble_bytes"
        | "_unpack_opargs"
        | "main"
        | "_Unknown.__repr__"
        | "Bytecode.__init__"
        | "Bytecode.__iter__"
        | "Bytecode.__repr__" => None,
        _ => return None,
    })
}
