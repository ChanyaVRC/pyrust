//! CPython 3.12.3 docstrings of `configparser`, generated from the reference
//! interpreter's `__doc__` values.

pub(super) const MODULE_DOC: &str = r####"Configuration file parser.

A configuration file consists of sections, lead by a "[section]" header,
and followed by "name: value" entries, with continuations and such in
the style of RFC 822.

Intrinsic defaults can be specified by passing them into the
ConfigParser constructor as a dictionary.

class:

ConfigParser -- responsible for parsing a list of
                    configuration files, and managing the parsed database.

    methods:

    __init__(defaults=None, dict_type=_default_dict, allow_no_value=False,
             delimiters=('=', ':'), comment_prefixes=('#', ';'),
             inline_comment_prefixes=None, strict=True,
             empty_lines_in_values=True, default_section='DEFAULT',
             interpolation=<unset>, converters=<unset>):

        Create the parser. When `defaults` is given, it is initialized into the
        dictionary or intrinsic defaults. The keys must be strings, the values
        must be appropriate for %()s string interpolation.

        When `dict_type` is given, it will be used to create the dictionary
        objects for the list of sections, for the options within a section, and
        for the default values.

        When `delimiters` is given, it will be used as the set of substrings
        that divide keys from values.

        When `comment_prefixes` is given, it will be used as the set of
        substrings that prefix comments in empty lines. Comments can be
        indented.

        When `inline_comment_prefixes` is given, it will be used as the set of
        substrings that prefix comments in non-empty lines.

        When `strict` is True, the parser won't allow for any section or option
        duplicates while reading from a single source (file, string or
        dictionary). Default is True.

        When `empty_lines_in_values` is False (default: True), each empty line
        marks the end of an option. Otherwise, internal empty lines of
        a multiline option are kept as part of the value.

        When `allow_no_value` is True (default: False), options without
        values are accepted; the value presented for these is None.

        When `default_section` is given, the name of the special section is
        named accordingly. By default it is called ``"DEFAULT"`` but this can
        be customized to point to any other valid section name. Its current
        value can be retrieved using the ``parser_instance.default_section``
        attribute and may be modified at runtime.

        When `interpolation` is given, it should be an Interpolation subclass
        instance. It will be used as the handler for option value
        pre-processing when using getters. RawConfigParser objects don't do
        any sort of interpolation, whereas ConfigParser uses an instance of
        BasicInterpolation. The library also provides a ``zc.buildout``
        inspired ExtendedInterpolation implementation.

        When `converters` is given, it should be a dictionary where each key
        represents the name of a type converter and each value is a callable
        implementing the conversion from string to the desired datatype. Every
        converter gets its corresponding get*() method on the parser object and
        section proxies.

    sections()
        Return all the configuration section names, sans DEFAULT.

    has_section(section)
        Return whether the given section exists.

    has_option(section, option)
        Return whether the given option exists in the given section.

    options(section)
        Return list of configuration options for the named section.

    read(filenames, encoding=None)
        Read and parse the iterable of named configuration files, given by
        name.  A single filename is also allowed.  Non-existing files
        are ignored.  Return list of successfully read files.

    read_file(f, filename=None)
        Read and parse one configuration file, given as a file object.
        The filename defaults to f.name; it is only used in error
        messages (if f has no `name` attribute, the string `<???>` is used).

    read_string(string)
        Read configuration from a given string.

    read_dict(dictionary)
        Read configuration from a dictionary. Keys are section names,
        values are dictionaries with keys and values that should be present
        in the section. If the used dictionary type preserves order, sections
        and their keys will be added in order. Values are automatically
        converted to strings.

    get(section, option, raw=False, vars=None, fallback=_UNSET)
        Return a string value for the named option.  All % interpolations are
        expanded in the return values, based on the defaults passed into the
        constructor and the DEFAULT section.  Additional substitutions may be
        provided using the `vars` argument, which must be a dictionary whose
        contents override any pre-existing defaults. If `option` is a key in
        `vars`, the value from `vars` is used.

    getint(section, options, raw=False, vars=None, fallback=_UNSET)
        Like get(), but convert value to an integer.

    getfloat(section, options, raw=False, vars=None, fallback=_UNSET)
        Like get(), but convert value to a float.

    getboolean(section, options, raw=False, vars=None, fallback=_UNSET)
        Like get(), but convert value to a boolean (currently case
        insensitively defined as 0, false, no, off for False, and 1, true,
        yes, on for True).  Returns False or True.

    items(section=_UNSET, raw=False, vars=None)
        If section is given, return a list of tuples with (name, value) for
        each option in the section. Otherwise, return a list of tuples with
        (section_name, section_proxy) for each section, including DEFAULTSECT.

    remove_section(section)
        Remove the given file section and all its options.

    remove_option(section, option)
        Remove the given option from the given section.

    set(section, option, value)
        Set the given option.

    write(fp, space_around_delimiters=True)
        Write the configuration state in .ini format. If
        `space_around_delimiters` is True (the default), delimiters
        between keys and values are surrounded by spaces.
"####;

/// `Error.__doc__`.
pub(super) const ERROR_DOC: &str = r####"Base class for ConfigParser exceptions."####;

/// `NoSectionError.__doc__`.
pub(super) const NO_SECTION_ERROR_DOC: &str =
    r####"Raised when no section matches a requested option."####;

/// `DuplicateSectionError.__doc__`.
pub(super) const DUPLICATE_SECTION_ERROR_DOC: &str = r####"Raised when a section is repeated in an input source.

    Possible repetitions that raise this exception are: multiple creation
    using the API or in strict parsers when a section is found more than once
    in a single input file, string or dictionary.
    "####;

/// `DuplicateOptionError.__doc__`.
pub(super) const DUPLICATE_OPTION_ERROR_DOC: &str = r####"Raised by strict parsers when an option is repeated in an input source.

    Current implementation raises this exception only when an option is found
    more than once in a single file, string or dictionary.
    "####;

/// `NoOptionError.__doc__`.
pub(super) const NO_OPTION_ERROR_DOC: &str = r####"A requested option was not found."####;

/// `InterpolationError.__doc__`.
pub(super) const INTERPOLATION_ERROR_DOC: &str =
    r####"Base class for interpolation-related exceptions."####;

/// `InterpolationMissingOptionError.__doc__`.
pub(super) const INTERPOLATION_MISSING_OPTION_ERROR_DOC: &str =
    r####"A string substitution required a setting which was not available."####;

/// `InterpolationSyntaxError.__doc__`.
pub(super) const INTERPOLATION_SYNTAX_ERROR_DOC: &str = r####"Raised when the source text contains invalid syntax.

    Current implementation raises this exception when the source text into
    which substitutions are made does not conform to the required syntax.
    "####;

/// `InterpolationDepthError.__doc__`.
pub(super) const INTERPOLATION_DEPTH_ERROR_DOC: &str =
    r####"Raised when substitutions are nested too deeply."####;

/// `ParsingError.__doc__`.
pub(super) const PARSING_ERROR_DOC: &str =
    r####"Raised when a configuration file does not follow legal syntax."####;

/// `MissingSectionHeaderError.__doc__`.
pub(super) const MISSING_SECTION_HEADER_ERROR_DOC: &str =
    r####"Raised when a key-value pair is found before any section header."####;

/// `Interpolation.__doc__`.
pub(super) const INTERPOLATION_DOC: &str =
    r####"Dummy interpolation that passes the value through with no changes."####;

/// `BasicInterpolation.__doc__`.
pub(super) const BASIC_INTERPOLATION_DOC: &str = r####"Interpolation as implemented in the classic ConfigParser.

    The option values can contain format strings which refer to other values in
    the same section, or values in the special default section.

    For example:

        something: %(dir)s/whatever

    would resolve the "%(dir)s" to the value of dir.  All reference
    expansions are done late, on demand. If a user needs to use a bare % in
    a configuration file, she can escape it by writing %%. Other % usage
    is considered a user error and raises `InterpolationSyntaxError`."####;

/// `ExtendedInterpolation.__doc__`.
pub(super) const EXTENDED_INTERPOLATION_DOC: &str = r####"Advanced variant of interpolation, supports the syntax used by
    `zc.buildout`. Enables interpolation between sections."####;

/// `LegacyInterpolation.__doc__`.
pub(super) const LEGACY_INTERPOLATION_DOC: &str = r####"Deprecated interpolation used in old versions of ConfigParser.
    Use BasicInterpolation or ExtendedInterpolation instead."####;

/// `RawConfigParser.__doc__`.
pub(super) const RAW_CONFIG_PARSER_DOC: &str =
    r####"ConfigParser that does not do interpolation."####;

/// `ConfigParser.__doc__`.
pub(super) const CONFIG_PARSER_DOC: &str = r####"ConfigParser implementing interpolation."####;

/// `SectionProxy.__doc__`.
pub(super) const SECTION_PROXY_DOC: &str = r####"A proxy for a single section from a parser."####;

/// `ConverterMapping.__doc__`.
pub(super) const CONVERTER_MAPPING_DOC: &str = r####"Enables reuse of get*() methods between the parser and section proxies.

    If a parser class implements a getter directly, the value for the given
    key will be ``None``. The presence of the converter name here enables
    section proxies to find and use the implementation on the parser class.
    "####;

/// The docstring of a native `configparser` method, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(match registry_key {
        "configparser.RawConfigParser.sections" => {
            Some(r####"Return a list of section names, excluding [DEFAULT]"####)
        }
        "configparser.RawConfigParser.add_section" => Some(
            r####"Create a new section in the configuration.

        Raise DuplicateSectionError if a section by the specified name
        already exists. Raise ValueError if name is DEFAULT.
        "####,
        ),
        "configparser.RawConfigParser.has_section" => Some(
            r####"Indicate whether the named section is present in the configuration.

        The DEFAULT section is not acknowledged.
        "####,
        ),
        "configparser.RawConfigParser.options" => {
            Some(r####"Return a list of option names for the given section name."####)
        }
        "configparser.RawConfigParser.read" => Some(
            r####"Read and parse a filename or an iterable of filenames.

        Files that cannot be opened are silently ignored; this is
        designed so that you can specify an iterable of potential
        configuration file locations (e.g. current directory, user's
        home directory, systemwide directory), and all existing
        configuration files in the iterable will be read.  A single
        filename may also be given.

        Return list of successfully read files.
        "####,
        ),
        "configparser.RawConfigParser.read_file" => Some(
            r####"Like read() but the argument must be a file-like object.

        The `f` argument must be iterable, returning one line at a time.
        Optional second argument is the `source` specifying the name of the
        file being read. If not given, it is taken from f.name. If `f` has no
        `name` attribute, `<???>` is used.
        "####,
        ),
        "configparser.RawConfigParser.read_string" => {
            Some(r####"Read configuration from a given string."####)
        }
        "configparser.RawConfigParser.read_dict" => Some(
            r####"Read configuration from a dictionary.

        Keys are section names, values are dictionaries with keys and values
        that should be present in the section. If the used dictionary type
        preserves order, sections and their keys will be added in order.

        All types held in the dictionary are converted to strings during
        reading, including section names, option names and keys.

        Optional second argument is the `source` specifying the name of the
        dictionary being read.
        "####,
        ),
        "configparser.RawConfigParser.get" => Some(
            r####"Get an option value for a given section.

        If `vars` is provided, it must be a dictionary. The option is looked up
        in `vars` (if provided), `section`, and in `DEFAULTSECT` in that order.
        If the key is not found and `fallback` is provided, it is used as
        a fallback value. `None` can be provided as a `fallback` value.

        If interpolation is enabled and the optional argument `raw` is False,
        all interpolations are expanded in the return values.

        Arguments `raw`, `vars`, and `fallback` are keyword only.

        The section DEFAULT is special.
        "####,
        ),
        "configparser.RawConfigParser.items" => Some(
            r####"Return a list of (name, value) tuples for each option in a section.

        All % interpolations are expanded in the return values, based on the
        defaults passed into the constructor, unless the optional argument
        `raw` is true.  Additional substitutions may be provided using the
        `vars` argument, which must be a dictionary whose contents overrides
        any pre-existing defaults.

        The section DEFAULT is special.
        "####,
        ),
        "configparser.RawConfigParser.popitem" => Some(
            r####"Remove a section from the parser and return it as
        a (section_name, section_proxy) tuple. If no section is present, raise
        KeyError.

        The section DEFAULT is never returned because it cannot be removed.
        "####,
        ),
        "configparser.RawConfigParser.has_option" => Some(
            r####"Check for the existence of a given option in a given section.
        If the specified `section` is None or an empty string, DEFAULT is
        assumed. If the specified `section` does not exist, returns False."####,
        ),
        "configparser.RawConfigParser.set" => Some(r####"Set an option."####),
        "configparser.RawConfigParser.write" => Some(
            r####"Write an .ini-format representation of the configuration state.

        If `space_around_delimiters` is True (the default), delimiters
        between keys and values are surrounded by spaces.

        Please note that comments in the original configuration file are not
        preserved when writing the configuration back.
        "####,
        ),
        "configparser.RawConfigParser._write_section" => {
            Some(r####"Write a single section to the specified `fp`."####)
        }
        "configparser.RawConfigParser.remove_option" => Some(r####"Remove an option."####),
        "configparser.RawConfigParser.remove_section" => Some(r####"Remove a file section."####),
        "configparser.RawConfigParser._read" => Some(
            r####"Parse a sectioned configuration file.

        Each section in a configuration file contains a header, indicated by
        a name in square brackets (`[]`), plus key/value options, indicated by
        `name` and `value` delimited with a specific substring (`=` or `:` by
        default).

        Values can span multiple lines, as long as they are indented deeper
        than the first line of the value. Depending on the parser's mode, blank
        lines may be treated as parts of multiline values or ignored.

        Configuration files may include comments, prefixed by specific
        characters (`#` and `;` by default). Comments may appear on their own
        in an otherwise empty line or may be entered in lines holding values or
        section names. Please note that comments get stripped off when reading configuration files.
        "####,
        ),
        "configparser.RawConfigParser._read_defaults" => Some(
            r####"Read the defaults passed in the initializer.
        Note: values can be non-string."####,
        ),
        "configparser.RawConfigParser._unify_values" => Some(
            r####"Create a sequence of lookups with 'vars' taking priority over
        the 'section' which takes priority over the DEFAULTSECT.

        "####,
        ),
        "configparser.RawConfigParser._convert_to_boolean" => Some(
            r####"Return a boolean value translating from other types if necessary.
        "####,
        ),
        "configparser.RawConfigParser._validate_value_types" => Some(
            r####"Raises a TypeError for non-string values.

        The only legal non-string value if we allow valueless
        options is None, so we need to check if the value is a
        string if:
        - we do not allow valueless options, or
        - we allow valueless options but the value is not None

        For compatibility reasons this method is not used in classic set()
        for RawConfigParsers. It is invoked in every case for mapping protocol
        access and in ConfigParser.set().
        "####,
        ),
        "configparser.ConfigParser.set" => Some(
            r####"Set an option.  Extends RawConfigParser.set by validating type and
        interpolation syntax on the value."####,
        ),
        "configparser.ConfigParser.add_section" => Some(
            r####"Create a new section in the configuration.  Extends
        RawConfigParser.add_section by validating if the section name is
        a string."####,
        ),
        "configparser.ConfigParser._read_defaults" => Some(
            r####"Reads the defaults passed in the initializer, implicitly converting
        values to strings like the rest of the API.

        Does not perform interpolation for backwards compatibility.
        "####,
        ),
        "configparser.SectionProxy.__init__" => {
            Some(r####"Creates a view on a section of the specified `name` in `parser`."####)
        }
        "configparser.SectionProxy.get" => Some(
            r####"Get an option value.

        Unless `fallback` is provided, `None` will be returned if the option
        is not found.

        "####,
        ),
        "configparser.Error.__init__"
        | "configparser.Error.__repr__"
        | "configparser.NoSectionError.__init__"
        | "configparser.DuplicateSectionError.__init__"
        | "configparser.DuplicateOptionError.__init__"
        | "configparser.NoOptionError.__init__"
        | "configparser.InterpolationError.__init__"
        | "configparser.InterpolationMissingOptionError.__init__"
        | "configparser.InterpolationDepthError.__init__"
        | "configparser.ParsingError.__init__"
        | "configparser.ParsingError.append"
        | "configparser.MissingSectionHeaderError.__init__"
        | "configparser.Interpolation.before_get"
        | "configparser.Interpolation.before_set"
        | "configparser.Interpolation.before_read"
        | "configparser.Interpolation.before_write"
        | "configparser.BasicInterpolation.before_get"
        | "configparser.BasicInterpolation.before_set"
        | "configparser.BasicInterpolation._interpolate_some"
        | "configparser.ExtendedInterpolation.before_get"
        | "configparser.ExtendedInterpolation.before_set"
        | "configparser.ExtendedInterpolation._interpolate_some"
        | "configparser.LegacyInterpolation.__init__"
        | "configparser.LegacyInterpolation.before_get"
        | "configparser.LegacyInterpolation.before_set"
        | "configparser.LegacyInterpolation._interpolation_replace"
        | "configparser.RawConfigParser.__init__"
        | "configparser.RawConfigParser.defaults"
        | "configparser.RawConfigParser._get"
        | "configparser.RawConfigParser._get_conv"
        | "configparser.RawConfigParser.getint"
        | "configparser.RawConfigParser.getfloat"
        | "configparser.RawConfigParser.getboolean"
        | "configparser.RawConfigParser.optionxform"
        | "configparser.RawConfigParser.__getitem__"
        | "configparser.RawConfigParser.__setitem__"
        | "configparser.RawConfigParser.__delitem__"
        | "configparser.RawConfigParser.__contains__"
        | "configparser.RawConfigParser.__len__"
        | "configparser.RawConfigParser.__iter__"
        | "configparser.RawConfigParser._join_multiline_values"
        | "configparser.RawConfigParser._handle_error"
        | "configparser.SectionProxy.__repr__"
        | "configparser.SectionProxy.__getitem__"
        | "configparser.SectionProxy.__setitem__"
        | "configparser.SectionProxy.__delitem__"
        | "configparser.SectionProxy.__contains__"
        | "configparser.SectionProxy.__len__"
        | "configparser.SectionProxy.__iter__"
        | "configparser.SectionProxy._options"
        | "configparser.ConverterMapping.__init__"
        | "configparser.ConverterMapping.__getitem__"
        | "configparser.ConverterMapping.__setitem__"
        | "configparser.ConverterMapping.__delitem__"
        | "configparser.ConverterMapping.__iter__"
        | "configparser.ConverterMapping.__len__" => None,
        _ => return None,
    })
}
