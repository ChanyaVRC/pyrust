//! CPython 3.12.3 docstrings for the native `logging` module.

pub(super) const MODULE_DOC: &str = "\nLogging package for Python. Based on PEP 282 and comments thereto in\ncomp.lang.python.\n\nCopyright (C) 2001-2022 Vinay Sajip. All Rights Reserved.\n\nTo use, simply 'import logging' and log away!\n";

pub(super) const LOG_RECORD_DOC: &str = "\n    A LogRecord instance represents an event being logged.\n\n    LogRecord instances are created every time something is logged. They\n    contain all the information pertinent to the event being logged. The\n    main information passed in is in msg and args, which are combined\n    using str(msg) % args to create the message field of the record. The\n    record also includes information such as when the record was created,\n    the source line where the logging call was made, and any exception\n    information to be logged.\n    ";

pub(super) const FORMATTER_DOC: &str = "\n    Formatter instances are used to convert a LogRecord to text.\n\n    Formatters need to know how a LogRecord is constructed. They are\n    responsible for converting a LogRecord to (usually) a string which can\n    be interpreted by either a human or an external system. The base Formatter\n    allows a formatting string to be specified. If none is supplied, the\n    style-dependent default value, \"%(message)s\", \"{message}\", or\n    \"${message}\", is used.\n    ";

pub(super) const BUFFERING_FORMATTER_DOC: &str =
    "\n    A formatter suitable for formatting a number of records.\n    ";

pub(super) const FILTER_DOC: &str = "\n    Filter instances are used to perform arbitrary filtering of LogRecords.\n\n    Loggers and Handlers can optionally use Filter instances to filter\n    records as desired. The base filter class only allows events which are\n    below a certain point in the logger hierarchy. For example, a filter\n    initialized with \"A.B\" will allow events logged by loggers \"A.B\",\n    \"A.B.C\", \"A.B.C.D\", \"A.B.D\" etc. but not \"A.BB\", \"B.A.B\" etc. If\n    initialized with the empty string, all events are passed.\n    ";

pub(super) const FILTERER_DOC: &str = "\n    A base class for loggers and handlers which allows them to share\n    common code.\n    ";

pub(super) const HANDLER_DOC: &str = "\n    Handler instances dispatch logging events to specific destinations.\n\n    The base handler class. Acts as a placeholder which defines the Handler\n    interface. Handlers can optionally use Formatter instances to format\n    records as desired. By default, no formatter is specified; in this case,\n    the 'raw' message as determined by record.message is logged.\n    ";

pub(super) const STREAM_HANDLER_DOC: &str = "\n    A handler class which writes logging records, appropriately formatted,\n    to a stream. Note that this class does not close the stream, as\n    sys.stdout or sys.stderr may be used.\n    ";

pub(super) const FILE_HANDLER_DOC: &str =
    "\n    A handler class which writes formatted logging records to disk files.\n    ";

pub(super) const NULL_HANDLER_DOC: &str = "\n    This handler does nothing. It's intended to be used to avoid the\n    \"No handlers could be found for logger XXX\" one-off warning. This is\n    important for library code, which may contain code to log events. If a user\n    of the library does not configure logging, the one-off warning might be\n    produced; to avoid this, the library developer simply needs to instantiate\n    a NullHandler and add it to the top-level logger of the library module or\n    package.\n    ";

pub(super) const STDERR_HANDLER_DOC: &str = "\n    This class is like a StreamHandler using sys.stderr, but always uses\n    whatever sys.stderr is currently set to rather than the value of\n    sys.stderr at handler construction time.\n    ";

pub(super) const PLACEHOLDER_DOC: &str = "\n    PlaceHolder instances are used in the Manager logger hierarchy to take\n    the place of nodes for which no loggers have been defined. This class is\n    intended for internal use only and not as part of the public API.\n    ";

pub(super) const MANAGER_DOC: &str = "\n    There is [under normal circumstances] just one Manager instance, which\n    holds the hierarchy of loggers.\n    ";

pub(super) const LOGGER_DOC: &str = "\n    Instances of the Logger class represent a single logging channel. A\n    \"logging channel\" indicates an area of an application. Exactly how an\n    \"area\" is defined is up to the application developer. Since an\n    application can have any number of areas, logging channels are identified\n    by a unique string. Application areas can be nested (e.g. an area\n    of \"input processing\" might include sub-areas \"read CSV files\", \"read\n    XLS files\" and \"read Gnumeric files\"). To cater for this natural nesting,\n    channel names are organized into a namespace hierarchy where levels are\n    separated by periods, much like Java or Python package names. So in the\n    instance given above, channel names might be \"input\" and \"input.csv\",\n    \"input.xls\" and \"input.gnu\". There is no arbitrary limit to the depth of\n    nesting.\n    ";

pub(super) const ROOT_LOGGER_DOC: &str = "\n    A root logger is not that different to any other logger, except that\n    it must have a logging level and there is only one instance of it in\n    the hierarchy.\n    ";

pub(super) const LOGGER_ADAPTER_DOC: &str = "\n    An adapter for loggers which makes it easier to specify contextual\n    information in logging output.\n    ";

/// Lookup table for `native_callable_doc` (`logging.<name>`).
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let short = registry_key.strip_prefix("logging.")?;
    let doc = match short {
        "getLevelName" => {
            Some("Return the textual or numeric representation of logging level 'level'.")
        }
        "addLevelName" => Some("Associate 'levelName' with 'level'."),
        "_acquireLock" => {
            Some("Acquire the module-level lock for serializing access to shared data.")
        }
        "_releaseLock" => Some("Release the module-level lock acquired by calling _acquireLock()."),
        "_is_internal_frame" => {
            Some("Signal whether the frame is a CPython or logging module internal.")
        }
        "setLogRecordFactory" => {
            Some("Set the factory to be used when instantiating a log record.")
        }
        "getLogRecordFactory" => {
            Some("Return the factory to be used when instantiating a log record.")
        }
        "makeLogRecord" => Some(
            "Make a LogRecord whose attributes are defined by the specified dictionary,\n    This function is useful for converting a logging event received over\n    a socket connection (which is sent as a dictionary) into a LogRecord\n    instance.",
        ),
        "getHandlerByName" => Some(
            "Get a handler with the specified *name*, or None if there isn't one with\n    that name.",
        ),
        "getHandlerNames" => Some("Return all known handler names as an immutable set."),
        "setLoggerClass" => Some(
            "Set the class to be used when instantiating a logger. The class should\n    define __init__() such that only a name argument is required, and the\n    'level' argument is optional.",
        ),
        "getLoggerClass" => Some("Return the class to be used when instantiating a logger."),
        "basicConfig" => Some("Do basic configuration for the logging system."),
        "getLogger" => Some(
            "Return a logger with the specified name, creating it if necessary.\n\n    If no name is specified, return the root logger.",
        ),
        "critical" => Some(
            "Log a message with severity 'CRITICAL' on the root logger. If the logger\n    has no handlers, call basicConfig() to add a console handler with a\n    pre-defined format.",
        ),
        "fatal" => Some("Don't use this function, use critical() instead."),
        "error" => Some(
            "Log a message with severity 'ERROR' on the root logger. If the logger has\n    no handlers, call basicConfig() to add a console handler with a pre-defined\n    format.",
        ),
        "exception" => Some(
            "Log a message with severity 'ERROR' on the root logger, with exception\n    information. If the logger has no handlers, basicConfig() is called to add\n    a console handler with a pre-defined format.",
        ),
        "warning" => Some(
            "Log a message with severity 'WARNING' on the root logger. If the logger\n    has no handlers, call basicConfig() to add a console handler with a\n    pre-defined format.",
        ),
        "warn" => Some("Log a message with severity 'WARNING' on the root logger (deprecated)."),
        "info" => Some(
            "Log a message with severity 'INFO' on the root logger. If the logger has\n    no handlers, call basicConfig() to add a console handler with a pre-defined\n    format.",
        ),
        "debug" => Some(
            "Log a message with severity 'DEBUG' on the root logger. If the logger has\n    no handlers, call basicConfig() to add a console handler with a pre-defined\n    format.",
        ),
        "log" => Some(
            "Log 'msg % args' with the integer severity 'level' on the root logger. If\n    the logger has no handlers, call basicConfig() to add a console handler\n    with a pre-defined format.",
        ),
        "disable" => Some("Disable all logging calls of severity 'level' and below."),
        "shutdown" => Some(
            "Perform any cleanup actions in the logging system (e.g. flushing\n    buffers).\n\n    Should be called at application exit.",
        ),
        "captureWarnings" => Some(
            "If capture is true, redirect all warnings to the logging package.\n    If capture is False, ensure that warnings are not redirected to logging\n    but to their original destinations.",
        ),
        "LogRecord.getMessage" => Some(
            "Return the message for this LogRecord after merging any user-supplied\n        arguments with the message.",
        ),
        "PercentStyle.validate" => {
            Some("Validate the input format, ensure it matches the correct style.")
        }
        "StrFormatStyle.validate" => {
            Some("Validate the input format, ensure it is the correct string formatting style.")
        }
        "Formatter.formatTime" => {
            Some("Return the creation time of the specified LogRecord as formatted text.")
        }
        "Formatter.formatException" => {
            Some("Format and return the specified exception information as a string.")
        }
        "Formatter.usesTime" => Some("Check if the format uses the creation time of the record."),
        "Formatter.formatStack" => Some("Format stack information string."),
        "Formatter.format" => Some("Format the specified record as text."),
        "Logger.findCaller" => Some(
            "Find the stack frame of the caller so that we can note the source\n        file name, line number and function name.",
        ),
        "Logger.makeRecord" => Some(
            "A factory method which can be overridden in subclasses to create\n        specialized LogRecords.",
        ),
        _ => return None,
    };
    Some(doc)
}
