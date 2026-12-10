//! Docstrings for the native `ast` module (CPython 3.12.3 `Lib/ast.py`).

pub(super) const PARSE_DOC: &str = "\
    Parse the source into an AST node.\n\
    Equivalent to compile(source, filename, mode, PyCF_ONLY_AST).\n\
    Pass type_comments=True to get back type comments where the syntax allows.\n";

pub(super) const LITERAL_EVAL_DOC: &str = "\
    Evaluate an expression node or a string containing only a Python\n\
    expression.  The string or node provided may only consist of the following\n\
    Python literal structures: strings, bytes, numbers, tuples, lists, dicts,\n\
    sets, booleans, and None.\n\
\n\
    Caution: A complex expression can overflow the C stack and cause a crash.\n";

pub(super) const DUMP_DOC: &str = "\
    Return a formatted dump of the tree in node.  This is mainly useful for\n\
    debugging purposes.  If annotate_fields is true (by default),\n\
    the returned string will show the names and the values for fields.\n\
    If annotate_fields is false, the result string will be more compact by\n\
    omitting unambiguous field names.  Attributes such as line\n\
    numbers and column offsets are not dumped by default.  If this is wanted,\n\
    include_attributes can be set to true.  If indent is a non-negative\n\
    integer or string, then the tree will be pretty-printed with that indent\n\
    level. None (the default) selects the single line representation.\n";

pub(super) const COPY_LOCATION_DOC: &str = "\
    Copy source location (`lineno`, `col_offset`, `end_lineno`, and `end_col_offset`\n\
    attributes) from *old_node* to *new_node* if possible, and return *new_node*.\n";

pub(super) const FIX_MISSING_LOCATIONS_DOC: &str = "\
    When you compile a node tree with compile(), the compiler expects lineno and\n\
    col_offset attributes for every node that supports them.  This is rather\n\
    tedious to fill in for generated nodes, so this helper adds these attributes\n\
    recursively where not already set, by setting them to the values of the\n\
    parent node.  It works recursively starting at *node*.\n";

pub(super) const INCREMENT_LINENO_DOC: &str = "\
    Increment the line number and end line number of each node in the tree\n\
    starting at *node* by *n*. This is useful to \"move code\" to a different\n\
    location in a file.\n";

pub(super) const ITER_FIELDS_DOC: &str = "\
    Yield a tuple of ``(fieldname, value)`` for each field in ``node._fields``\n\
    that is present on *node*.\n";

pub(super) const ITER_CHILD_NODES_DOC: &str = "\
    Yield all direct child nodes of *node*, that is, all fields that are nodes\n\
    and all items of fields that are lists of nodes.\n";

pub(super) const GET_DOCSTRING_DOC: &str = "\
    Return the docstring for the given node or None if no docstring can\n\
    be found.  If the node provided does not have docstrings a TypeError\n\
    will be raised.\n\
\n\
    If *clean* is `True`, all tabs are expanded to spaces and any whitespace\n\
    that can be uniformly removed from the second line onwards is removed.\n";

pub(super) const GET_SOURCE_SEGMENT_DOC: &str = "\
    Get source code segment of the *source* that generated *node*.\n\
\n\
    If some location information (`lineno`, `end_lineno`, `col_offset`,\n\
    or `end_col_offset`) is missing, return None.\n\
\n\
    If *padded* is `True`, the first line of a multi-line statement will\n\
    be padded with spaces to match its original position.\n";

pub(super) const WALK_DOC: &str = "\
    Recursively yield all descendant nodes in the tree starting at *node*\n\
    (including *node* itself), in no specified order.  This is useful if you\n\
    only want to modify nodes in place and don't care about the context.\n";

pub(super) const NODE_VISITOR_DOC: &str = "\
    A node visitor base class that walks the abstract syntax tree and calls a\n\
    visitor function for every node found.  This function may return a value\n\
    which is forwarded by the `visit` method.\n\
\n\
    This class is meant to be subclassed, with the subclass adding visitor\n\
    methods.\n\
\n\
    Per default the visitor functions for the nodes are ``'visit_'`` +\n\
    class name of the node.  So a `TryFinally` node visit function would\n\
    be `visit_TryFinally`.  This behavior can be changed by overriding\n\
    the `visit` method.  If no visitor function exists for a node\n\
    (return value `None`) the `generic_visit` visitor is used instead.\n\
\n\
    Don't use the `NodeVisitor` if you want to apply changes to nodes during\n\
    traversing.  For this a special visitor exists (`NodeTransformer`) that\n\
    allows modifications.\n";

pub(super) const NODE_TRANSFORMER_DOC: &str = "\
    A :class:`NodeVisitor` subclass that walks the abstract syntax tree and\n\
    allows modification of nodes.\n\
\n\
    The `NodeTransformer` will walk the AST and use the return value of the\n\
    visitor methods to replace or remove the old node.  If the return value of\n\
    the visitor method is ``None``, the node will be removed from its location,\n\
    otherwise it is replaced with the return value.  The return value may be the\n\
    original node in which case no replacement takes place.\n";

pub(super) const UNPARSER_DOC: &str = "\
    Methods in this class recursively traverse an AST and\n\
    output source code for the abstract syntax; original formatting\n\
    is disregarded.\n";

pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    match registry_key {
        "ast.parse" => Some(Some(PARSE_DOC)),
        "ast.literal_eval" => Some(Some(LITERAL_EVAL_DOC)),
        "ast.dump" => Some(Some(DUMP_DOC)),
        "ast.copy_location" => Some(Some(COPY_LOCATION_DOC)),
        "ast.fix_missing_locations" => Some(Some(FIX_MISSING_LOCATIONS_DOC)),
        "ast.increment_lineno" => Some(Some(INCREMENT_LINENO_DOC)),
        "ast.iter_fields" => Some(Some(ITER_FIELDS_DOC)),
        "ast.iter_child_nodes" => Some(Some(ITER_CHILD_NODES_DOC)),
        "ast.get_docstring" => Some(Some(GET_DOCSTRING_DOC)),
        "ast.get_source_segment" => Some(Some(GET_SOURCE_SEGMENT_DOC)),
        "ast.walk" => Some(Some(WALK_DOC)),
        "ast.NodeVisitor.visit" => Some(Some("Visit a node.")),
        "ast.NodeVisitor.generic_visit" => Some(Some(
            "Called if no explicit visitor function exists for a node.",
        )),
        "ast._Unparser.visit" => Some(Some(
            "Outputs a source code string that, if converted back to an ast\n\
             (using ast.parse) will generate an AST equivalent to *node*",
        )),
        _ => None,
    }
}
