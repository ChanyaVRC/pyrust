//! CPython 3.12.3's `Lib/inspect.py` docstrings.
pub(super) const MODULE_DOC: &str = r#"Get useful information from live Python objects.

This module encapsulates the interface provided by the internal special
attributes (co_*, im_*, tb_*, etc.) in a friendlier fashion.
It also provides some help for examining source code and class layout.

Here are some of the useful functions provided by this module:

    ismodule(), isclass(), ismethod(), isfunction(), isgeneratorfunction(),
        isgenerator(), istraceback(), isframe(), iscode(), isbuiltin(),
        isroutine() - check object types
    getmembers() - get members of an object that satisfy a given condition

    getfile(), getsourcefile(), getsource() - find an object's source code
    getdoc(), getcomments() - get documentation on an object
    getmodule() - determine the module that an object came from
    getclasstree() - arrange classes so as to represent their hierarchy

    getargvalues(), getcallargs() - get info about function arguments
    getfullargspec() - same, with support for Python 3 features
    formatargvalues() - format an argument spec
    getouterframes(), getinnerframes() - get info about frames
    currentframe() - get the current stack frame
    stack(), trace() - get info about frames on the stack or in a traceback

    signature() - get a Signature object for the callable

    get_annotations() - safely compute an object's annotations
"#;
pub(super) const PARAMETER_DOC: &str = r#"Represents a parameter in a function signature.

    Has the following public attributes:

    * name : str
        The name of the parameter as a string.
    * default : object
        The default value for the parameter if specified.  If the
        parameter has no default value, this attribute is set to
        `Parameter.empty`.
    * annotation
        The annotation for the parameter if specified.  If the
        parameter has no annotation, this attribute is set to
        `Parameter.empty`.
    * kind : str
        Describes how argument values are bound to the parameter.
        Possible values: `Parameter.POSITIONAL_ONLY`,
        `Parameter.POSITIONAL_OR_KEYWORD`, `Parameter.VAR_POSITIONAL`,
        `Parameter.KEYWORD_ONLY`, `Parameter.VAR_KEYWORD`.
    "#;
pub(super) const SIGNATURE_DOC: &str = r#"A Signature object represents the overall signature of a function.
    It stores a Parameter object for each parameter accepted by the
    function, as well as information specific to the function itself.

    A Signature object has the following public attributes and methods:

    * parameters : OrderedDict
        An ordered mapping of parameters' names to the corresponding
        Parameter objects (keyword-only arguments are in the same order
        as listed in `code.co_varnames`).
    * return_annotation : object
        The annotation for the return type of the function if specified.
        If the function has no annotation for its return type, this
        attribute is set to `Signature.empty`.
    * bind(*args, **kwargs) -> BoundArguments
        Creates a mapping from positional and keyword arguments to
        parameters.
    * bind_partial(*args, **kwargs) -> BoundArguments
        Creates a partial mapping from positional and keyword arguments
        to parameters (simulating 'functools.partial' behavior.)
    "#;
pub(super) const BOUNDARGUMENTS_DOC: &str = r#"Result of `Signature.bind` call.  Holds the mapping of arguments
    to the function's parameters.

    Has the following public attributes:

    * arguments : dict
        An ordered mutable mapping of parameters' names to arguments' values.
        Does not contain arguments' default values.
    * signature : Signature
        The Signature object that created this instance.
    * args : tuple
        Tuple of positional arguments values.
    * kwargs : dict
        Dict of keyword arguments values.
    "#;
pub(super) const BLOCKFINDER_DOC: &str =
    r#"Provide a tokeneater() method to detect the end of a code block."#;
pub(super) const VOID_DOC: &str = r#"A private marker - used in Parameter & Signature."#;
pub(super) const EMPTY_DOC: &str = r#"Marker object for Signature.empty and Parameter.empty."#;

/// The docstring of a native `inspect` callable, by registry name:
/// `Some(None)` for a known callable without one.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("inspect.")?;
    Some(match name {
        "get_annotations" => Some(
            r#"Compute the annotations dict for an object.

    obj may be a callable, class, or module.
    Passing in an object of any other type raises TypeError.

    Returns a dict.  get_annotations() returns a new dict every time
    it's called; calling it twice on the same object will return two
    different but equivalent dicts.

    This function handles several details for you:

      * If eval_str is true, values of type str will
        be un-stringized using eval().  This is intended
        for use with stringized annotations
        ("from __future__ import annotations").
      * If obj doesn't have an annotations dict, returns an
        empty dict.  (Functions and methods always have an
        annotations dict; classes, modules, and other types of
        callables may not.)
      * Ignores inherited annotations on classes.  If a class
        doesn't have its own annotations dict, returns an empty dict.
      * All accesses to object members and dict values are done
        using getattr() and dict.get() for safety.
      * Always, always, always returns a freshly-created dict.

    eval_str controls whether or not values of type str are replaced
    with the result of calling eval() on those values:

      * If eval_str is true, eval() is called on values of type str.
      * If eval_str is false (the default), values of type str are unchanged.

    globals and locals are passed in to eval(); see the documentation
    for eval() for more information.  If either globals or locals is
    None, this function may replace that value with a context-specific
    default, contingent on type(obj):

      * If obj is a module, globals defaults to obj.__dict__.
      * If obj is a class, globals defaults to
        sys.modules[obj.__module__].__dict__ and locals
        defaults to the obj class namespace.
      * If obj is a callable, globals defaults to obj.__globals__,
        although if obj is a wrapped function (using
        functools.update_wrapper()) it is first unwrapped.
    "#,
        ),
        "ismodule" => Some(r#"Return true if the object is a module."#),
        "isclass" => Some(r#"Return true if the object is a class."#),
        "ismethod" => Some(r#"Return true if the object is an instance method."#),
        "ismethoddescriptor" => Some(
            r#"Return true if the object is a method descriptor.

    But not if ismethod() or isclass() or isfunction() are true.

    This is new in Python 2.2, and, for example, is true of int.__add__.
    An object passing this test has a __get__ attribute but not a __set__
    attribute, but beyond that the set of attributes varies.  __name__ is
    usually sensible, and __doc__ often is.

    Methods implemented via descriptors that also pass one of the other
    tests return false from the ismethoddescriptor() test, simply because
    the other tests promise more -- you can, e.g., count on having the
    __func__ attribute (etc) when an object passes ismethod()."#,
        ),
        "isdatadescriptor" => Some(
            r#"Return true if the object is a data descriptor.

    Data descriptors have a __set__ or a __delete__ attribute.  Examples are
    properties (defined in Python) and getsets and members (defined in C).
    Typically, data descriptors will also have __name__ and __doc__ attributes
    (properties, getsets, and members have both of these attributes), but this
    is not guaranteed."#,
        ),
        "ismemberdescriptor" => Some(
            r#"Return true if the object is a member descriptor.

        Member descriptors are specialized descriptors defined in extension
        modules."#,
        ),
        "isgetsetdescriptor" => Some(
            r#"Return true if the object is a getset descriptor.

        getset descriptors are specialized descriptors defined in extension
        modules."#,
        ),
        "isfunction" => Some(
            r#"Return true if the object is a user-defined function.

    Function objects provide these attributes:
        __doc__         documentation string
        __name__        name with which this function was defined
        __code__        code object containing compiled function bytecode
        __defaults__    tuple of any default values for arguments
        __globals__     global namespace in which this function was defined
        __annotations__ dict of parameter annotations
        __kwdefaults__  dict of keyword only parameters with defaults"#,
        ),
        "_has_code_flag" => Some(
            r#"Return true if ``f`` is a function (or a method or functools.partial
    wrapper wrapping a function) whose code object has the given ``flag``
    set in its flags."#,
        ),
        "isgeneratorfunction" => Some(
            r#"Return true if the object is a user-defined generator function.

    Generator function objects provide the same attributes as functions.
    See help(isfunction) for a list of attributes."#,
        ),
        "_has_coroutine_mark" => None,
        "markcoroutinefunction" => Some(
            r#"
    Decorator to ensure callable is recognised as a coroutine function.
    "#,
        ),
        "iscoroutinefunction" => Some(
            r#"Return true if the object is a coroutine function.

    Coroutine functions are normally defined with "async def" syntax, but may
    be marked via markcoroutinefunction.
    "#,
        ),
        "isasyncgenfunction" => Some(
            r#"Return true if the object is an asynchronous generator function.

    Asynchronous generator functions are defined with "async def"
    syntax and have "yield" expressions in their body.
    "#,
        ),
        "isasyncgen" => Some(r#"Return true if the object is an asynchronous generator."#),
        "isgenerator" => Some(
            r#"Return true if the object is a generator.

    Generator objects provide these attributes:
        __iter__        defined to support iteration over container
        close           raises a new GeneratorExit exception inside the
                        generator to terminate the iteration
        gi_code         code object
        gi_frame        frame object or possibly None once the generator has
                        been exhausted
        gi_running      set to 1 when generator is executing, 0 otherwise
        next            return the next item from the container
        send            resumes the generator and "sends" a value that becomes
                        the result of the current yield-expression
        throw           used to raise an exception inside the generator"#,
        ),
        "iscoroutine" => Some(r#"Return true if the object is a coroutine."#),
        "isawaitable" => Some(r#"Return true if object can be passed to an ``await`` expression."#),
        "istraceback" => Some(
            r#"Return true if the object is a traceback.

    Traceback objects provide these attributes:
        tb_frame        frame object at this level
        tb_lasti        index of last attempted instruction in bytecode
        tb_lineno       current line number in Python source code
        tb_next         next inner traceback object (called by this level)"#,
        ),
        "isframe" => Some(
            r#"Return true if the object is a frame object.

    Frame objects provide these attributes:
        f_back          next outer frame object (this frame's caller)
        f_builtins      built-in namespace seen by this frame
        f_code          code object being executed in this frame
        f_globals       global namespace seen by this frame
        f_lasti         index of last attempted instruction in bytecode
        f_lineno        current line number in Python source code
        f_locals        local namespace seen by this frame
        f_trace         tracing function for this frame, or None"#,
        ),
        "iscode" => Some(
            r#"Return true if the object is a code object.

    Code objects provide these attributes:
        co_argcount         number of arguments (not including *, ** args
                            or keyword only arguments)
        co_code             string of raw compiled bytecode
        co_cellvars         tuple of names of cell variables
        co_consts           tuple of constants used in the bytecode
        co_filename         name of file in which this code object was created
        co_firstlineno      number of first line in Python source code
        co_flags            bitmap: 1=optimized | 2=newlocals | 4=*arg | 8=**arg
                            | 16=nested | 32=generator | 64=nofree | 128=coroutine
                            | 256=iterable_coroutine | 512=async_generator
        co_freevars         tuple of names of free variables
        co_posonlyargcount  number of positional only arguments
        co_kwonlyargcount   number of keyword only arguments (not including ** arg)
        co_lnotab           encoded mapping of line numbers to bytecode indices
        co_name             name with which this code object was defined
        co_names            tuple of names other than arguments and function locals
        co_nlocals          number of local variables
        co_stacksize        virtual machine stack space required
        co_varnames         tuple of names of arguments and local variables"#,
        ),
        "isbuiltin" => Some(
            r#"Return true if the object is a built-in function or method.

    Built-in functions and methods provide these attributes:
        __doc__         documentation string
        __name__        original name of this function or method
        __self__        instance to which a method is bound, or None"#,
        ),
        "ismethodwrapper" => Some(r#"Return true if the object is a method wrapper."#),
        "isroutine" => Some(r#"Return true if the object is any kind of function or method."#),
        "isabstract" => Some(r#"Return true if the object is an abstract base class (ABC)."#),
        "_getmembers" => None,
        "getmembers" => Some(
            r#"Return all members of an object as (name, value) pairs sorted by name.
    Optionally, only return members that satisfy a given predicate."#,
        ),
        "getmembers_static" => Some(
            r#"Return all members of an object as (name, value) pairs sorted by name
    without triggering dynamic lookup via the descriptor protocol,
    __getattr__ or __getattribute__. Optionally, only return members that
    satisfy a given predicate.

    Note: this function may not be able to retrieve all members
       that getmembers can fetch (like dynamically created attributes)
       and may find members that getmembers can't (like descriptors
       that raise AttributeError). It can also return descriptor objects
       instead of instance members in some cases.
    "#,
        ),
        "classify_class_attrs" => Some(
            r#"Return list of attribute-descriptor tuples.

    For each name in dir(cls), the return list contains a 4-tuple
    with these elements:

        0. The name (a string).

        1. The kind of attribute this is, one of these strings:
               'class method'    created via classmethod()
               'static method'   created via staticmethod()
               'property'        created via property()
               'method'          any other flavor of method or descriptor
               'data'            not a method

        2. The class which defined this attribute (a class).

        3. The object as obtained by calling getattr; if this fails, or if the
           resulting object does not live anywhere in the class' mro (including
           metaclasses) then the object is looked up in the defining class's
           dict (found by walking the mro).

    If one of the items in dir(cls) is stored in the metaclass it will now
    be discovered and not have None be listed as the class in which it was
    defined.  Any items whose home class cannot be discovered are skipped.
    "#,
        ),
        "getmro" => {
            Some(r#"Return tuple of base classes (including cls) in method resolution order."#)
        }
        "unwrap" => Some(
            r#"Get the object wrapped by *func*.

   Follows the chain of :attr:`__wrapped__` attributes returning the last
   object in the chain.

   *stop* is an optional callback accepting an object in the wrapper chain
   as its sole argument that allows the unwrapping to be terminated early if
   the callback returns a true value. If the callback never returns a true
   value, the last object in the chain is returned as usual. For example,
   :func:`signature` uses this to stop unwrapping if any object in the
   chain has a ``__signature__`` attribute defined.

   :exc:`ValueError` is raised if a cycle is encountered.

    "#,
        ),
        "indentsize" => {
            Some(r#"Return the indent size, in spaces, at the start of a line of text."#)
        }
        "_findclass" => None,
        "_finddoc" => None,
        "getdoc" => Some(
            r#"Get the documentation string for an object.

    All tabs are expanded to spaces.  To clean up docstrings that are
    indented to line up with blocks of code, any whitespace than can be
    uniformly removed from the second line onwards is removed."#,
        ),
        "cleandoc" => Some(
            r#"Clean up indentation from docstrings.

    Any whitespace that can be uniformly removed from the second line
    onwards is removed."#,
        ),
        "getfile" => Some(r#"Work out which source or compiled file an object was defined in."#),
        "getmodulename" => Some(r#"Return the module name for a given file, or None."#),
        "getsourcefile" => Some(
            r#"Return the filename that can be used to locate an object's source.
    Return None if no way can be identified to get the source.
    "#,
        ),
        "getabsfile" => Some(
            r#"Return an absolute path to the source or compiled file for an object.

    The idea is for each object to have a unique origin, so this routine
    normalizes the result as much as possible."#,
        ),
        "getmodule" => Some(r#"Return the module an object was defined in, or None if not found."#),
        "_ClassFinder.__init__" => None,
        "_ClassFinder.visit_FunctionDef" => None,
        "_ClassFinder.visit_ClassDef" => None,
        "findsource" => Some(
            r#"Return the entire source file and starting line number for an object.

    The argument may be a module, class, method, function, traceback, frame,
    or code object.  The source code is returned as a list of all the lines
    in the file and the line number indexes a line in that list.  An OSError
    is raised if the source code cannot be retrieved."#,
        ),
        "getcomments" => Some(
            r#"Get lines of comments immediately preceding an object's source code.

    Returns None when source can't be found.
    "#,
        ),
        "BlockFinder.__init__" => None,
        "BlockFinder.tokeneater" => None,
        "getblock" => Some(r#"Extract the block of code at the top of the given list of lines."#),
        "getsourcelines" => Some(
            r#"Return a list of source lines and starting line number for an object.

    The argument may be a module, class, method, function, traceback, frame,
    or code object.  The source code is returned as a list of the lines
    corresponding to the object and the line number indicates where in the
    original source file the first line of code was found.  An OSError is
    raised if the source code cannot be retrieved."#,
        ),
        "getsource" => Some(
            r#"Return the text of the source code for an object.

    The argument may be a module, class, method, function, traceback, frame,
    or code object.  The source code is returned as a single string.  An
    OSError is raised if the source code cannot be retrieved."#,
        ),
        "walktree" => Some(r#"Recursive helper function for getclasstree()."#),
        "getclasstree" => Some(
            r#"Arrange the given list of classes into a hierarchy of nested lists.

    Where a nested list appears, it contains classes derived from the class
    whose entry immediately precedes the list.  Each entry is a 2-tuple
    containing a class and a tuple of its base classes.  If the 'unique'
    argument is true, exactly one entry appears in the returned structure
    for each class in the given list.  Otherwise, classes using multiple
    inheritance and their descendants will appear multiple times."#,
        ),
        "getargs" => Some(
            r#"Get information about the arguments accepted by a code object.

    Three things are returned: (args, varargs, varkw), where
    'args' is the list of argument names. Keyword-only arguments are
    appended. 'varargs' and 'varkw' are the names of the * and **
    arguments or None."#,
        ),
        "getfullargspec" => Some(
            r#"Get the names and default values of a callable object's parameters.

    A tuple of seven things is returned:
    (args, varargs, varkw, defaults, kwonlyargs, kwonlydefaults, annotations).
    'args' is a list of the parameter names.
    'varargs' and 'varkw' are the names of the * and ** parameters or None.
    'defaults' is an n-tuple of the default values of the last n parameters.
    'kwonlyargs' is a list of keyword-only parameter names.
    'kwonlydefaults' is a dictionary mapping names from kwonlyargs to defaults.
    'annotations' is a dictionary mapping parameter names to annotations.

    Notable differences from inspect.signature():
      - the "self" parameter is always reported, even for bound methods
      - wrapper chains defined by __wrapped__ *not* unwrapped automatically
    "#,
        ),
        "getargvalues" => Some(
            r#"Get information about arguments passed into a particular frame.

    A tuple of four things is returned: (args, varargs, varkw, locals).
    'args' is a list of the argument names.
    'varargs' and 'varkw' are the names of the * and ** arguments or None.
    'locals' is the locals dictionary of the given frame."#,
        ),
        "formatannotation" => None,
        "formatannotationrelativeto" => None,
        "formatargvalues" => Some(
            r#"Format an argument spec from the 4 values returned by getargvalues.

    The first four arguments are (args, varargs, varkw, locals).  The
    next four arguments are the corresponding optional formatting functions
    that are called to turn names and values into strings.  The ninth
    argument is an optional function to format the sequence of arguments."#,
        ),
        "_missing_arguments" => None,
        "_too_many" => None,
        "getcallargs" => Some(
            r#"Get the mapping of arguments to values.

    A dict is returned, with keys the function argument names (including the
    names of the * and ** arguments, if any), and values the respective bound
    values from 'positional' and 'named'."#,
        ),
        "getclosurevars" => Some(
            r#"
    Get the mapping of free variables to their current values.

    Returns a named tuple of dicts mapping the current nonlocal, global
    and builtin references as seen by the body of the function. A final
    set of unbound names that could not be resolved is also provided.
    "#,
        ),
        "Traceback.__new__" => None,
        "Traceback.__repr__" => None,
        "_get_code_position_from_tb" => None,
        "_get_code_position" => None,
        "getframeinfo" => Some(
            r#"Get information about a frame or traceback object.

    A tuple of five things is returned: the filename, the line number of
    the current line, the function name, a list of lines of context from
    the source code, and the index of the current line within that list.
    The optional second argument specifies the number of lines of context
    to return, which are centered around the current line."#,
        ),
        "getlineno" => {
            Some(r#"Get the line number from a frame object, allowing for optimization."#)
        }
        "FrameInfo.__new__" => None,
        "FrameInfo.__repr__" => None,
        "getouterframes" => Some(
            r#"Get a list of records for a frame and all higher (calling) frames.

    Each record contains a frame object, filename, line number, function
    name, a list of lines of context, and index within the context."#,
        ),
        "getinnerframes" => Some(
            r#"Get a list of records for a traceback's frame and all lower frames.

    Each record contains a frame object, filename, line number, function
    name, a list of lines of context, and index within the context."#,
        ),
        "currentframe" => {
            Some(r#"Return the frame of the caller or None if this is not possible."#)
        }
        "stack" => Some(r#"Return a list of records for the stack above the caller's frame."#),
        "trace" => Some(r#"Return a list of records for the stack below the current exception."#),
        "_check_instance" => None,
        "_check_class" => None,
        "_shadowed_dict" => None,
        "getattr_static" => Some(
            r#"Retrieve attributes without triggering dynamic lookup via the
       descriptor protocol,  __getattr__ or __getattribute__.

       Note: this function may not be able to retrieve all attributes
       that getattr can fetch (like dynamically created attributes)
       and may find attributes that getattr can't (like descriptors
       that raise AttributeError). It can also return descriptor objects
       instead of instance members in some cases. See the
       documentation for details.
    "#,
        ),
        "getgeneratorstate" => Some(
            r#"Get current state of a generator-iterator.

    Possible states are:
      GEN_CREATED: Waiting to start execution.
      GEN_RUNNING: Currently being executed by the interpreter.
      GEN_SUSPENDED: Currently suspended at a yield expression.
      GEN_CLOSED: Execution has completed.
    "#,
        ),
        "getgeneratorlocals" => Some(
            r#"
    Get the mapping of generator local variables to their current values.

    A dict is returned, with the keys the local variable names and values the
    bound values."#,
        ),
        "getcoroutinestate" => Some(
            r#"Get current state of a coroutine object.

    Possible states are:
      CORO_CREATED: Waiting to start execution.
      CORO_RUNNING: Currently being executed by the interpreter.
      CORO_SUSPENDED: Currently suspended at an await expression.
      CORO_CLOSED: Execution has completed.
    "#,
        ),
        "getcoroutinelocals" => Some(
            r#"
    Get the mapping of coroutine local variables to their current values.

    A dict is returned, with the keys the local variable names and values the
    bound values."#,
        ),
        "getasyncgenstate" => Some(
            r#"Get current state of an asynchronous generator object.

    Possible states are:
      AGEN_CREATED: Waiting to start execution.
      AGEN_RUNNING: Currently being executed by the interpreter.
      AGEN_SUSPENDED: Currently suspended at a yield expression.
      AGEN_CLOSED: Execution has completed.
    "#,
        ),
        "getasyncgenlocals" => Some(
            r#"
    Get the mapping of asynchronous generator local variables to their current
    values.

    A dict is returned, with the keys the local variable names and values the
    bound values."#,
        ),
        "_signature_get_user_defined_method" => Some(
            r#"Private helper. Checks if ``cls`` has an attribute
    named ``method_name`` and returns it only if it is a
    pure python function.
    "#,
        ),
        "_signature_get_partial" => Some(
            r#"Private helper to calculate how 'wrapped_sig' signature will
    look like after applying a 'functools.partial' object (or alike)
    on it.
    "#,
        ),
        "_signature_bound_method" => Some(
            r#"Private helper to transform signatures for unbound
    functions to bound methods.
    "#,
        ),
        "_signature_is_builtin" => Some(
            r#"Private helper to test if `obj` is a callable that might
    support Argument Clinic's __text_signature__ protocol.
    "#,
        ),
        "_signature_is_functionlike" => Some(
            r#"Private helper to test if `obj` is a duck type of FunctionType.
    A good example of such objects are functions compiled with
    Cython, which have all attributes that a pure Python function
    would have, but have their code statically compiled.
    "#,
        ),
        "_signature_strip_non_python_syntax" => Some(
            r#"
    Private helper function. Takes a signature in Argument Clinic's
    extended signature format.

    Returns a tuple of two things:
      * that signature re-rendered in standard Python syntax, and
      * the index of the "self" parameter (generally 0), or None if
        the function does not have a "self" parameter.
    "#,
        ),
        "_signature_fromstr" => Some(
            r#"Private helper to parse content of '__text_signature__'
    and return a Signature based on it.
    "#,
        ),
        "_signature_from_builtin" => Some(
            r#"Private helper function to get signature for
    builtin callables.
    "#,
        ),
        "_signature_from_function" => {
            Some(r#"Private helper: constructs Signature for the given python function."#)
        }
        "_descriptor_get" => None,
        "_signature_from_callable" => Some(
            r#"Private helper function to get signature for arbitrary
    callable objects.
    "#,
        ),
        "_ParameterKind.__str__" => None,
        "Parameter.__init__" => None,
        "Parameter.__reduce__" => None,
        "Parameter.__setstate__" => None,
        "Parameter.replace" => Some(r#"Creates a customized copy of the Parameter."#),
        "Parameter.__str__" => None,
        "Parameter.__repr__" => None,
        "Parameter.__hash__" => None,
        "Parameter.__eq__" => None,
        "BoundArguments.__init__" => None,
        "BoundArguments.apply_defaults" => Some(
            r#"Set default values for missing arguments.

        For variable-positional arguments (*args) the default is an
        empty tuple.

        For variable-keyword arguments (**kwargs) the default is an
        empty dict.
        "#,
        ),
        "BoundArguments.__eq__" => None,
        "BoundArguments.__setstate__" => None,
        "BoundArguments.__getstate__" => None,
        "BoundArguments.__repr__" => None,
        "Signature.__init__" => Some(
            r#"Constructs Signature from the given list of Parameter
        objects and 'return_annotation'.  All arguments are optional.
        "#,
        ),
        "Signature.from_callable" => Some(r#"Constructs Signature for the given callable object."#),
        "Signature.replace" => Some(
            r#"Creates a customized copy of the Signature.
        Pass 'parameters' and/or 'return_annotation' arguments
        to override them in the new copy.
        "#,
        ),
        "Signature._hash_basis" => None,
        "Signature.__hash__" => None,
        "Signature.__eq__" => None,
        "Signature._bind" => Some(r#"Private method. Don't use directly."#),
        "Signature.bind" => Some(
            r#"Get a BoundArguments object, that maps the passed `args`
        and `kwargs` to the function's signature.  Raises `TypeError`
        if the passed arguments can not be bound.
        "#,
        ),
        "Signature.bind_partial" => Some(
            r#"Get a BoundArguments object, that partially maps the
        passed `args` and `kwargs` to the function's signature.
        Raises `TypeError` if the passed arguments can not be bound.
        "#,
        ),
        "Signature.__reduce__" => None,
        "Signature.__setstate__" => None,
        "Signature.__repr__" => None,
        "Signature.__str__" => None,
        "signature" => Some(r#"Get a signature object for the passed callable."#),
        "formatannotationrelativeto.<locals>._formatannotation" => None,
        "_shadowed_dict_from_mro_tuple" => None,
        "_static_getmro" => None,
        "_get_dunder_dict_of_class" => None,
        "_main" => Some(" Logic for inspecting an object given at command line "),
        _ => return None,
    })
}

/// `__text_signature__` of each native callable, as `inspect.signature`
/// reports the source's `def` (only where every default is a literal or
/// `_empty`, which `Parameter.__str__` renders as no default).
pub(super) fn text_signature(name: &str) -> Option<&'static str> {
    Some(match name {
        "get_annotations" => r#"(obj, *, globals=None, locals=None, eval_str=False)"#,
        "ismodule" => r#"(object)"#,
        "isclass" => r#"(object)"#,
        "ismethod" => r#"(object)"#,
        "ismethoddescriptor" => r#"(object)"#,
        "isdatadescriptor" => r#"(object)"#,
        "ismemberdescriptor" => r#"(object)"#,
        "isgetsetdescriptor" => r#"(object)"#,
        "isfunction" => r#"(object)"#,
        "_has_code_flag" => r#"(f, flag)"#,
        "isgeneratorfunction" => r#"(obj)"#,
        "_has_coroutine_mark" => r#"(f)"#,
        "markcoroutinefunction" => r#"(func)"#,
        "iscoroutinefunction" => r#"(obj)"#,
        "isasyncgenfunction" => r#"(obj)"#,
        "isasyncgen" => r#"(object)"#,
        "isgenerator" => r#"(object)"#,
        "iscoroutine" => r#"(object)"#,
        "isawaitable" => r#"(object)"#,
        "istraceback" => r#"(object)"#,
        "isframe" => r#"(object)"#,
        "iscode" => r#"(object)"#,
        "isbuiltin" => r#"(object)"#,
        "ismethodwrapper" => r#"(object)"#,
        "isroutine" => r#"(object)"#,
        "isabstract" => r#"(object)"#,
        "_getmembers" => r#"(object, predicate, getter)"#,
        "getmembers" => r#"(object, predicate=None)"#,
        "getmembers_static" => r#"(object, predicate=None)"#,
        "classify_class_attrs" => r#"(cls)"#,
        "getmro" => r#"(cls)"#,
        "unwrap" => r#"(func, *, stop=None)"#,
        "indentsize" => r#"(line)"#,
        "_findclass" => r#"(func)"#,
        "_finddoc" => r#"(obj)"#,
        "getdoc" => r#"(object)"#,
        "cleandoc" => r#"(doc)"#,
        "getfile" => r#"(object)"#,
        "getmodulename" => r#"(path)"#,
        "getsourcefile" => r#"(object)"#,
        "getabsfile" => r#"(object, _filename=None)"#,
        "getmodule" => r#"(object, _filename=None)"#,
        "findsource" => r#"(object)"#,
        "getcomments" => r#"(object)"#,
        "BlockFinder.__init__" => r#"(self)"#,
        "BlockFinder.tokeneater" => r#"(self, type, token, srowcol, erowcol, line)"#,
        "getblock" => r#"(lines)"#,
        "getsourcelines" => r#"(object)"#,
        "getsource" => r#"(object)"#,
        "walktree" => r#"(classes, children, parent)"#,
        "getclasstree" => r#"(classes, unique=False)"#,
        "getargs" => r#"(co)"#,
        "getfullargspec" => r#"(func)"#,
        "getargvalues" => r#"(frame)"#,
        "formatannotation" => r#"(annotation, base_module=None)"#,
        "formatannotationrelativeto" => r#"(object)"#,
        "_missing_arguments" => r#"(f_name, argnames, pos, values)"#,
        "_too_many" => r#"(f_name, args, kwonly, varargs, defcount, given, values)"#,
        "getcallargs" => r#"(func, /, *positional, **named)"#,
        "getclosurevars" => r#"(func)"#,
        "Traceback.__new__" => {
            r#"(cls, filename, lineno, function, code_context, index, *, positions=None)"#
        }
        "Traceback.__repr__" => r#"(self)"#,
        "_get_code_position_from_tb" => r#"(tb)"#,
        "_get_code_position" => r#"(code, instruction_index)"#,
        "getframeinfo" => r#"(frame, context=1)"#,
        "getlineno" => r#"(frame)"#,
        "FrameInfo.__new__" => {
            r#"(cls, frame, filename, lineno, function, code_context, index, *, positions=None)"#
        }
        "FrameInfo.__repr__" => r#"(self)"#,
        "getouterframes" => r#"(frame, context=1)"#,
        "getinnerframes" => r#"(tb, context=1)"#,
        "currentframe" => r#"()"#,
        "stack" => r#"(context=1)"#,
        "trace" => r#"(context=1)"#,
        "_check_instance" => r#"(obj, attr)"#,
        "_check_class" => r#"(klass, attr)"#,
        "_shadowed_dict" => r#"(klass)"#,
        "getgeneratorstate" => r#"(generator)"#,
        "getgeneratorlocals" => r#"(generator)"#,
        "getcoroutinestate" => r#"(coroutine)"#,
        "getcoroutinelocals" => r#"(coroutine)"#,
        "getasyncgenstate" => r#"(agen)"#,
        "getasyncgenlocals" => r#"(agen)"#,
        "_signature_get_user_defined_method" => r#"(cls, method_name)"#,
        "_signature_get_partial" => r#"(wrapped_sig, partial, extra_args=())"#,
        "_signature_bound_method" => r#"(sig)"#,
        "_signature_is_builtin" => r#"(obj)"#,
        "_signature_is_functionlike" => r#"(obj)"#,
        "_signature_strip_non_python_syntax" => r#"(signature)"#,
        "_signature_fromstr" => r#"(cls, obj, s, skip_bound_arg=True)"#,
        "_signature_from_builtin" => r#"(cls, func, skip_bound_arg=True)"#,
        "_signature_from_function" => {
            r#"(cls, func, skip_bound_arg=True, globals=None, locals=None, eval_str=False)"#
        }
        "_descriptor_get" => r#"(descriptor, obj)"#,
        "_signature_from_callable" => {
            r#"(obj, *, follow_wrapper_chains=True, skip_bound_arg=True, globals=None, locals=None, eval_str=False, sigcls)"#
        }
        "Parameter.__init__" => r#"(self, name, kind, *, default, annotation)"#,
        "Parameter.__reduce__" => r#"(self)"#,
        "Parameter.__setstate__" => r#"(self, state)"#,
        "Parameter.__str__" => r#"(self)"#,
        "Parameter.__repr__" => r#"(self)"#,
        "Parameter.__hash__" => r#"(self)"#,
        "Parameter.__eq__" => r#"(self, other)"#,
        "BoundArguments.__init__" => r#"(self, signature, arguments)"#,
        "BoundArguments.apply_defaults" => r#"(self)"#,
        "BoundArguments.__eq__" => r#"(self, other)"#,
        "BoundArguments.__setstate__" => r#"(self, state)"#,
        "BoundArguments.__getstate__" => r#"(self)"#,
        "BoundArguments.__repr__" => r#"(self)"#,
        "Signature.__init__" => {
            r#"(self, parameters=None, *, return_annotation, __validate_parameters__=True)"#
        }
        "Signature.from_callable" => {
            r#"(cls, obj, *, follow_wrapped=True, globals=None, locals=None, eval_str=False)"#
        }
        "Signature._hash_basis" => r#"(self)"#,
        "Signature.__hash__" => r#"(self)"#,
        "Signature.__eq__" => r#"(self, other)"#,
        "Signature._bind" => r#"(self, args, kwargs, *, partial=False)"#,
        "Signature.bind" => r#"(self, /, *args, **kwargs)"#,
        "Signature.bind_partial" => r#"(self, /, *args, **kwargs)"#,
        "Signature.__reduce__" => r#"(self)"#,
        "Signature.__setstate__" => r#"(self, state)"#,
        "Signature.__repr__" => r#"(self)"#,
        "Signature.__str__" => r#"(self)"#,
        "signature" => {
            r#"(obj, *, follow_wrapped=True, globals=None, locals=None, eval_str=False)"#
        }
        "_main" => r#"()"#,
        _ => return None,
    })
}
