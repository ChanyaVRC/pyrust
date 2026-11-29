//! CPython 3.12.3's `Lib/traceback.py` docstrings.

pub(super) const MODULE_DOC: &str =
    r#"Extract, format and print information about Python stack traces."#;

pub(super) const FRAME_SUMMARY_DOC: &str = r#"Information about a single frame from a traceback.

    - :attr:`filename` The filename for the frame.
    - :attr:`lineno` The line within filename for the frame that was
      active when the frame was captured.
    - :attr:`name` The name of the function or method that was executing
      when the frame was captured.
    - :attr:`line` The text from the linecache module for the
      of code that was running when the frame was captured.
    - :attr:`locals` Either None if locals were not supplied, or a dict
      mapping the name to the repr() of the variable.
    "#;

pub(super) const STACK_SUMMARY_DOC: &str =
    r#"A list of FrameSummary objects, representing a stack of frames."#;

pub(super) const TRACEBACK_EXCEPTION_DOC: &str = r#"An exception ready for rendering.

    The traceback module captures enough attributes from the original exception
    to this intermediary form to ensure that no references are held, while
    still being able to fully print or format it.

    max_group_width and max_group_depth control the formatting of exception
    groups. The depth refers to the nesting level of the group, and the width
    refers to the size of a single exception group's exceptions array. The
    formatted output is truncated when either limit is exceeded.

    Use `from_exception` to create TracebackException instances from exception
    objects, or the constructor to create TracebackException instances from
    individual components.

    - :attr:`__cause__` A TracebackException of the original *__cause__*.
    - :attr:`__context__` A TracebackException of the original *__context__*.
    - :attr:`exceptions` For exception groups - a list of TracebackException
      instances for the nested *exceptions*.  ``None`` for other exceptions.
    - :attr:`__suppress_context__` The *__suppress_context__* value from the
      original exception.
    - :attr:`stack` A `StackSummary` representing the traceback.
    - :attr:`exc_type` The class of the original traceback.
    - :attr:`filename` For syntax errors - the filename where the error
      occurred.
    - :attr:`lineno` For syntax errors - the linenumber where the error
      occurred.
    - :attr:`end_lineno` For syntax errors - the end linenumber where the error
      occurred. Can be `None` if not present.
    - :attr:`text` For syntax errors - the text where the error
      occurred.
    - :attr:`offset` For syntax errors - the offset into the text where the
      error occurred.
    - :attr:`end_offset` For syntax errors - the end offset into the text where
      the error occurred. Can be `None` if not present.
    - :attr:`msg` For syntax errors - the compiler error message.
    "#;

/// The docstring of a native `traceback` callable, by registry name:
/// `Some(None)` for a callable without one.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("traceback.")?;
    Some(match name {
        "print_list" => Some(
            r#"Print the list of tuples as returned by extract_tb() or
    extract_stack() as a formatted stack trace to the given file."#,
        ),
        "format_list" => Some(
            r#"Format a list of tuples or FrameSummary objects for printing.

    Given a list of tuples or FrameSummary objects as returned by
    extract_tb() or extract_stack(), return a list of strings ready
    for printing.

    Each string in the resulting list corresponds to the item with the
    same index in the argument list.  Each string ends in a newline;
    the strings may contain internal newlines as well, for those items
    whose source text line is not None.
    "#,
        ),
        "print_tb" => Some(
            r#"Print up to 'limit' stack trace entries from the traceback 'tb'.

    If 'limit' is omitted or None, all entries are printed.  If 'file'
    is omitted or None, the output goes to sys.stderr; otherwise
    'file' should be an open file or file-like object with a write()
    method.
    "#,
        ),
        "format_tb" => Some(r#"A shorthand for 'format_list(extract_tb(tb, limit))'."#),
        "extract_tb" => Some(
            r#"
    Return a StackSummary object representing a list of
    pre-processed entries from traceback.

    This is useful for alternate formatting of stack traces.  If
    'limit' is omitted or None, all entries are extracted.  A
    pre-processed stack trace entry is a FrameSummary object
    containing attributes filename, lineno, name, and line
    representing the information that is usually printed for a stack
    trace.  The line is a string with leading and trailing
    whitespace stripped; if the source is not available it is None.
    "#,
        ),
        "print_exception" => Some(
            r#"Print exception up to 'limit' stack trace entries from 'tb' to 'file'.

    This differs from print_tb() in the following ways: (1) if
    traceback is not None, it prints a header "Traceback (most recent
    call last):"; (2) it prints the exception type and value after the
    stack trace; (3) if type is SyntaxError and value has the
    appropriate format, it prints the line where the syntax error
    occurred with a caret on the next line indicating the approximate
    position of the error.
    "#,
        ),
        "format_exception" => Some(
            r#"Format a stack trace and the exception information.

    The arguments have the same meaning as the corresponding arguments
    to print_exception().  The return value is a list of strings, each
    ending in a newline and some containing internal newlines.  When
    these lines are concatenated and printed, exactly the same text is
    printed as does print_exception().
    "#,
        ),
        "format_exception_only" => Some(
            r#"Format the exception part of a traceback.

    The return value is a list of strings, each ending in a newline.

    The list contains the exception's message, which is
    normally a single string; however, for :exc:`SyntaxError` exceptions, it
    contains several lines that (when printed) display detailed information
    about where the syntax error occurred. Following the message, the list
    contains the exception's ``__notes__``.
    "#,
        ),
        "print_exc" => {
            Some(r#"Shorthand for 'print_exception(sys.exception(), limit, file, chain)'."#)
        }
        "format_exc" => Some(r#"Like print_exc() but return a string."#),
        "print_last" => {
            Some(r#"This is a shorthand for 'print_exception(sys.last_exc, limit, file, chain)'."#)
        }
        "print_stack" => Some(
            r#"Print a stack trace from its invocation point.

    The optional 'f' argument can be used to specify an alternate
    stack frame at which to start. The optional 'limit' and 'file'
    arguments have the same meaning as for print_exception().
    "#,
        ),
        "format_stack" => Some(r#"Shorthand for 'format_list(extract_stack(f, limit))'."#),
        "extract_stack" => Some(
            r#"Extract the raw traceback from the current stack frame.

    The return value has the same format as for extract_tb().  The
    optional 'f' and 'limit' arguments have the same meaning as for
    print_stack().  Each item in the list is a quadruple (filename,
    line number, function name, text), and the entries are in order
    from oldest to newest stack frame.
    "#,
        ),
        "clear_frames" => {
            Some(r#"Clear all references to local variables in the frames of a traceback."#)
        }
        "walk_stack" => Some(
            r#"Walk a stack yielding the frame and line number for each frame.

    This will follow f.f_back from the given frame. If no frame is given, the
    current stack is used. Usually used with StackSummary.extract.
    "#,
        ),
        "walk_tb" => Some(
            r#"Walk a traceback yielding the frame and line number for each frame.

    This will follow tb.tb_next (and thus is in the opposite order to
    walk_stack). Usually used with StackSummary.extract.
    "#,
        ),
        "_display_width" => Some(
            r#"Calculate the extra amount of width space the given source
    code segment might take if it were to be displayed on a fixed
    width output device. Supports wide unicode characters and emojis."#,
        ),
        "FrameSummary.__init__" => Some(
            r#"Construct a FrameSummary.

        :param lookup_line: If True, `linecache` is consulted for the source
            code line. Otherwise, the line will be looked up when first needed.
        :param locals: If supplied the frame locals, which will be captured as
            object representations.
        :param line: If provided, use this instead of looking up the line in
            the linecache.
        "#,
        ),
        "StackSummary.extract" => Some(
            r#"Create a StackSummary from a traceback or stack object.

        :param frame_gen: A generator that yields (frame, lineno) tuples
            whose summaries are to be included in the stack.
        :param limit: None to include all frames or the number of frames to
            include.
        :param lookup_lines: If True, lookup lines for each frame immediately,
            otherwise lookup is deferred until the frame is rendered.
        :param capture_locals: If True, the local variables from each frame will
            be captured as object representations into the FrameSummary.
        "#,
        ),
        "StackSummary.from_list" => Some(
            r#"
        Create a StackSummary object from a supplied list of
        FrameSummary objects or old-style list of tuples.
        "#,
        ),
        "StackSummary.format_frame_summary" => Some(
            r#"Format the lines for a single FrameSummary.

        Returns a string representing one frame involved in the stack. This
        gets called for every frame to be printed in the stack summary.
        "#,
        ),
        "StackSummary.format" => Some(
            r#"Format the stack ready for printing.

        Returns a list of strings ready for printing.  Each string in the
        resulting list corresponds to a single frame from the stack.
        Each string ends in a newline; the strings may contain internal
        newlines as well, for those items with source text lines.

        For long sequences of the same frame and line, the first few
        repetitions are shown, followed by a summary line stating the exact
        number of further repetitions.
        "#,
        ),
        "TracebackException.from_exception" => {
            Some(r#"Create a TracebackException from an exception."#)
        }
        "TracebackException._load_lines" => {
            Some(r#"Private API. force all lines in the stack to be loaded."#)
        }
        "TracebackException.format_exception_only" => Some(
            r#"Format the exception part of the traceback.

        The return value is a generator of strings, each ending in a newline.

        Generator yields the exception message.
        For :exc:`SyntaxError` exceptions, it
        also yields (before the exception message)
        several lines that (when printed)
        display detailed information about where the syntax error occurred.
        Following the message, generator also yields
        all the exception's ``__notes__``.
        "#,
        ),
        "TracebackException._format_syntax_error" => {
            Some(r#"Format SyntaxError exceptions (internal helper)."#)
        }
        "TracebackException.format" => Some(
            r#"Format the exception.

        If chain is not *True*, *__cause__* and *__context__* will not be formatted.

        The return value is a generator of strings, each ending in a newline and
        some containing internal newlines. `print_exception` is a wrapper around
        this method which just prints the lines to a file.

        The message indicating which exception occurred is always the last
        string in the output.
        "#,
        ),
        "TracebackException.print" => {
            Some(r#"Print the result of self.format(chain=chain) to 'file'."#)
        }
        "_parse_value_tb"
        | "_format_final_exc_line"
        | "_safe_string"
        | "_walk_tb_with_full_positions"
        | "_get_code_position"
        | "_byte_offset_to_character_offset"
        | "_extract_caret_anchors_from_line_segment"
        | "_substitution_cost"
        | "_compute_suggestion_error"
        | "_levenshtein_distance"
        | "FrameSummary.__eq__"
        | "FrameSummary.__getitem__"
        | "FrameSummary.__iter__"
        | "FrameSummary.__repr__"
        | "FrameSummary.__len__"
        | "StackSummary._extract_from_extended_frame_gen"
        | "TracebackException.__init__"
        | "TracebackException.__eq__"
        | "TracebackException.__str__"
        | "_ExceptionPrintContext.__init__"
        | "_ExceptionPrintContext.indent"
        | "_ExceptionPrintContext.emit"
        | "_Sentinel.__repr__" => None,
        _ => return None,
    })
}
