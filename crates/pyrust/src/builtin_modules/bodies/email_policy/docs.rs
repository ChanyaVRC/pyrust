//! CPython 3.12.3's docstrings and signatures for `email._policybase` and
//! `email.policy`, read back by `__doc__` / `inspect.signature`.  Generated from
//! the live 3.12.3 objects (after `_extend_docstrings` has run).

/// `email._policybase` docstring.
pub(crate) const POLICYBASE_MODULE_DOC: &str = r####"Policy framework for the email package.

Allows fine grained feature control of how the package parses and emits data.
"####;

/// `email.policy` docstring.
pub(crate) const POLICY_MODULE_DOC: &str = r####"This will be the home for the policy that hooks in the new
code that adds all the email6 features.
"####;

/// `_PolicyBase` class docstring.
pub(crate) const POLICY_BASE_DOC: &str = r####"Policy Object basic framework.

    This class is useless unless subclassed.  A subclass should define
    class attributes with defaults for any values that are to be
    managed by the Policy object.  The constructor will then allow
    non-default values to be set for these attributes at instance
    creation time.  The instance will be callable, taking these same
    attributes keyword arguments, and returning a new instance
    identical to the called instance except for those values changed
    by the keyword arguments.  Instances may be added, yielding new
    instances with any non-default values from the right hand
    operand overriding those in the left hand operand.  That is,

        A + B == A(<non-default values of B>)

    The repr of an instance can be used to reconstruct the object
    if and only if the repr of the values can be used to reconstruct
    those values.

    "####;

/// `Policy` class docstring.
pub(crate) const POLICY_DOC: &str = r####"Controls for how messages are interpreted and formatted.

    Most of the classes and many of the methods in the email package accept
    Policy objects as parameters.  A Policy object contains a set of values and
    functions that control how input is interpreted and how output is rendered.
    For example, the parameter 'raise_on_defect' controls whether or not an RFC
    violation results in an error being raised or not, while 'max_line_length'
    controls the maximum length of output lines when a Message is serialized.

    Any valid attribute may be overridden when a Policy is created by passing
    it as a keyword argument to the constructor.  Policy objects are immutable,
    but a new Policy object can be created with only certain values changed by
    calling the Policy instance with keyword arguments.  Policy objects can
    also be added, producing a new Policy object in which the non-default
    attributes set in the right hand operand overwrite those specified in the
    left operand.

    Settable attributes:

    raise_on_defect     -- If true, then defects should be raised as errors.
                           Default: False.

    linesep             -- string containing the value to use as separation
                           between output lines.  Default '\n'.

    cte_type            -- Type of allowed content transfer encodings

                           7bit  -- ASCII only
                           8bit  -- Content-Transfer-Encoding: 8bit is allowed

                           Default: 8bit.  Also controls the disposition of
                           (RFC invalid) binary data in headers; see the
                           documentation of the binary_fold method.

    max_line_length     -- maximum length of lines, excluding 'linesep',
                           during serialization.  None or 0 means no line
                           wrapping is done.  Default is 78.

    mangle_from_        -- a flag that, when True escapes From_ lines in the
                           body of the message by putting a `>' in front of
                           them. This is used when the message is being
                           serialized by a generator. Default: True.

    message_factory     -- the class to use to create new message objects.
                           If the value is None, the default is Message.

    "####;

/// `Compat32` class docstring.
pub(crate) const COMPAT32_DOC: &str = r####"Controls for how messages are interpreted and formatted.

    Most of the classes and many of the methods in the email package accept
    Policy objects as parameters.  A Policy object contains a set of values and
    functions that control how input is interpreted and how output is rendered.
    For example, the parameter 'raise_on_defect' controls whether or not an RFC
    violation results in an error being raised or not, while 'max_line_length'
    controls the maximum length of output lines when a Message is serialized.

    Any valid attribute may be overridden when a Policy is created by passing
    it as a keyword argument to the constructor.  Policy objects are immutable,
    but a new Policy object can be created with only certain values changed by
    calling the Policy instance with keyword arguments.  Policy objects can
    also be added, producing a new Policy object in which the non-default
    attributes set in the right hand operand overwrite those specified in the
    left operand.

    Settable attributes:

    raise_on_defect     -- If true, then defects should be raised as errors.
                           Default: False.

    linesep             -- string containing the value to use as separation
                           between output lines.  Default '\n'.

    cte_type            -- Type of allowed content transfer encodings

                           7bit  -- ASCII only
                           8bit  -- Content-Transfer-Encoding: 8bit is allowed

                           Default: 8bit.  Also controls the disposition of
                           (RFC invalid) binary data in headers; see the
                           documentation of the binary_fold method.

    max_line_length     -- maximum length of lines, excluding 'linesep',
                           during serialization.  None or 0 means no line
                           wrapping is done.  Default is 78.

    mangle_from_        -- a flag that, when True escapes From_ lines in the
                           body of the message by putting a `>' in front of
                           them. This is used when the message is being
                           serialized by a generator. Default: True.

    message_factory     -- the class to use to create new message objects.
                           If the value is None, the default is Message.

    This particular policy is the backward compatibility Policy.  It
    replicates the behavior of the email package version 5.1.
    "####;

/// `EmailPolicy` class docstring.
pub(crate) const EMAIL_POLICY_DOC: &str = r####"Controls for how messages are interpreted and formatted.

    Most of the classes and many of the methods in the email package accept
    Policy objects as parameters.  A Policy object contains a set of values and
    functions that control how input is interpreted and how output is rendered.
    For example, the parameter 'raise_on_defect' controls whether or not an RFC
    violation results in an error being raised or not, while 'max_line_length'
    controls the maximum length of output lines when a Message is serialized.

    Any valid attribute may be overridden when a Policy is created by passing
    it as a keyword argument to the constructor.  Policy objects are immutable,
    but a new Policy object can be created with only certain values changed by
    calling the Policy instance with keyword arguments.  Policy objects can
    also be added, producing a new Policy object in which the non-default
    attributes set in the right hand operand overwrite those specified in the
    left operand.

    Settable attributes:

    raise_on_defect     -- If true, then defects should be raised as errors.
                           Default: False.

    linesep             -- string containing the value to use as separation
                           between output lines.  Default '\n'.

    cte_type            -- Type of allowed content transfer encodings

                           7bit  -- ASCII only
                           8bit  -- Content-Transfer-Encoding: 8bit is allowed

                           Default: 8bit.  Also controls the disposition of
                           (RFC invalid) binary data in headers; see the
                           documentation of the binary_fold method.

    max_line_length     -- maximum length of lines, excluding 'linesep',
                           during serialization.  None or 0 means no line
                           wrapping is done.  Default is 78.

    mangle_from_        -- a flag that, when True escapes From_ lines in the
                           body of the message by putting a `>' in front of
                           them. This is used when the message is being
                           serialized by a generator. Default: True.

    message_factory     -- the class to use to create new message objects.
                           If the value is None, the default is Message.

    PROVISIONAL

    The API extensions enabled by this policy are currently provisional.
    Refer to the documentation for details.

    This policy adds new header parsing and folding algorithms.  Instead of
    simple strings, headers are custom objects with custom attributes
    depending on the type of the field.  The folding algorithm fully
    implements RFCs 2047 and 5322.

    In addition to the settable attributes listed above that apply to
    all Policies, this policy adds the following additional attributes:

    utf8                -- if False (the default) message headers will be
                           serialized as ASCII, using encoded words to encode
                           any non-ASCII characters in the source strings.  If
                           True, the message headers will be serialized using
                           utf8 and will not contain encoded words (see RFC
                           6532 for more on this serialization format).

    refold_source       -- if the value for a header in the Message object
                           came from the parsing of some source, this attribute
                           indicates whether or not a generator should refold
                           that value when transforming the message back into
                           stream form.  The possible values are:

                           none  -- all source values use original folding
                           long  -- source values that have any line that is
                                    longer than max_line_length will be
                                    refolded
                           all  -- all values are refolded.

                           The default is 'long'.

    header_factory      -- a callable that takes two arguments, 'name' and
                           'value', where 'name' is a header field name and
                           'value' is an unfolded header field value, and
                           returns a string-like object that represents that
                           header.  A default header_factory is provided that
                           understands some of the RFC5322 header field types.
                           (Currently address fields and date fields have
                           special treatment, while all other fields are
                           treated as unstructured.  This list will be
                           completed before the extension is marked stable.)

    content_manager     -- an object with at least two methods: get_content
                           and set_content.  When the get_content or
                           set_content method of a Message object is called,
                           it calls the corresponding method of this object,
                           passing it the message object as its first argument,
                           and any arguments or keywords that were passed to
                           it as additional arguments.  The default
                           content_manager is
                           :data:`~email.contentmanager.raw_data_manager`.

    "####;

/// The docstring of a native callable, by registry name.
pub(crate) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    Some(match registry_key {
        "email._policybase._append_doc" => None,
        "email._policybase._extend_docstrings" => None,
        "email._policybase._PolicyBase.__init__" => Some(
            r####"Create new Policy, possibly overriding some defaults.

        See class docstring for a list of overridable attributes.

        "####,
        ),
        "email._policybase._PolicyBase.__repr__" => None,
        "email._policybase._PolicyBase.clone" => Some(
            r####"Return a new instance with specified attributes changed.

        The new instance has the same attribute values as the current object,
        except for the changes passed in as keyword arguments.

        "####,
        ),
        "email._policybase._PolicyBase.__setattr__" => None,
        "email._policybase._PolicyBase.__add__" => Some(
            r####"Non-default values from right operand override those from left.

        The object returned is a new instance of the subclass.

        "####,
        ),
        "email._policybase.Policy.handle_defect" => Some(
            r####"Based on policy, either raise defect or call register_defect.

            handle_defect(obj, defect)

        defect should be a Defect subclass, but in any case must be an
        Exception subclass.  obj is the object on which the defect should be
        registered if it is not raised.  If the raise_on_defect is True, the
        defect is raised as an error, otherwise the object and the defect are
        passed to register_defect.

        This method is intended to be called by parsers that discover defects.
        The email package parsers always call it with Defect instances.

        "####,
        ),
        "email._policybase.Policy.register_defect" => Some(
            r####"Record 'defect' on 'obj'.

        Called by handle_defect if raise_on_defect is False.  This method is
        part of the Policy API so that Policy subclasses can implement custom
        defect handling.  The default implementation calls the append method of
        the defects attribute of obj.  The objects used by the email package by
        default that get passed to this method will always have a defects
        attribute with an append method.

        "####,
        ),
        "email._policybase.Policy.header_max_count" => Some(
            r####"Return the maximum allowed number of headers named 'name'.

        Called when a header is added to a Message object.  If the returned
        value is not 0 or None, and there are already a number of headers with
        the name 'name' equal to the value returned, a ValueError is raised.

        Because the default behavior of Message's __setitem__ is to append the
        value to the list of headers, it is easy to create duplicate headers
        without realizing it.  This method allows certain headers to be limited
        in the number of instances of that header that may be added to a
        Message programmatically.  (The limit is not observed by the parser,
        which will faithfully produce as many headers as exist in the message
        being parsed.)

        The default implementation returns None for all header names.
        "####,
        ),
        "email._policybase.Policy.header_source_parse" => Some(
            r####"Given a list of linesep terminated strings constituting the lines of
        a single header, return the (name, value) tuple that should be stored
        in the model.  The input lines should retain their terminating linesep
        characters.  The lines passed in by the email package may contain
        surrogateescaped binary data.
        "####,
        ),
        "email._policybase.Policy.header_store_parse" => Some(
            r####"Given the header name and the value provided by the application
        program, return the (name, value) that should be stored in the model.
        "####,
        ),
        "email._policybase.Policy.header_fetch_parse" => Some(
            r####"Given the header name and the value from the model, return the value
        to be returned to the application program that is requesting that
        header.  The value passed in by the email package may contain
        surrogateescaped binary data if the lines were parsed by a BytesParser.
        The returned value should not contain any surrogateescaped data.

        "####,
        ),
        "email._policybase.Policy.fold" => Some(
            r####"Given the header name and the value from the model, return a string
        containing linesep characters that implement the folding of the header
        according to the policy controls.  The value passed in by the email
        package may contain surrogateescaped binary data if the lines were
        parsed by a BytesParser.  The returned value should not contain any
        surrogateescaped data.

        "####,
        ),
        "email._policybase.Policy.fold_binary" => Some(
            r####"Given the header name and the value from the model, return binary
        data containing linesep characters that implement the folding of the
        header according to the policy controls.  The value passed in by the
        email package may contain surrogateescaped binary data.

        "####,
        ),
        "email._policybase.Compat32._sanitize_header" => None,
        "email._policybase.Compat32.header_source_parse" => Some(
            r####"Given a list of linesep terminated strings constituting the lines of
        a single header, return the (name, value) tuple that should be stored
        in the model.  The input lines should retain their terminating linesep
        characters.  The lines passed in by the email package may contain
        surrogateescaped binary data.
        The name is parsed as everything up to the ':' and returned unmodified.
        The value is determined by stripping leading whitespace off the
        remainder of the first line, joining all subsequent lines together, and
        stripping any trailing carriage return or linefeed characters.

        "####,
        ),
        "email._policybase.Compat32.header_store_parse" => Some(
            r####"Given the header name and the value provided by the application
        program, return the (name, value) that should be stored in the model.
        The name and value are returned unmodified.
        "####,
        ),
        "email._policybase.Compat32.header_fetch_parse" => Some(
            r####"Given the header name and the value from the model, return the value
        to be returned to the application program that is requesting that
        header.  The value passed in by the email package may contain
        surrogateescaped binary data if the lines were parsed by a BytesParser.
        The returned value should not contain any surrogateescaped data.

        If the value contains binary data, it is converted into a Header object
        using the unknown-8bit charset.  Otherwise it is returned unmodified.
        "####,
        ),
        "email._policybase.Compat32.fold" => Some(
            r####"Given the header name and the value from the model, return a string
        containing linesep characters that implement the folding of the header
        according to the policy controls.  The value passed in by the email
        package may contain surrogateescaped binary data if the lines were
        parsed by a BytesParser.  The returned value should not contain any
        surrogateescaped data.

        Headers are folded using the Header folding algorithm, which preserves
        existing line breaks in the value, and wraps each resulting line to the
        max_line_length.  Non-ASCII binary data are CTE encoded using the
        unknown-8bit charset.

        "####,
        ),
        "email._policybase.Compat32.fold_binary" => Some(
            r####"Given the header name and the value from the model, return binary
        data containing linesep characters that implement the folding of the
        header according to the policy controls.  The value passed in by the
        email package may contain surrogateescaped binary data.

        Headers are folded using the Header folding algorithm, which preserves
        existing line breaks in the value, and wraps each resulting line to the
        max_line_length.  If cte_type is 7bit, non-ascii binary data is CTE
        encoded using the unknown-8bit charset.  Otherwise the original source
        header is used, with its existing line breaks and/or binary data.

        "####,
        ),
        "email._policybase.Compat32._fold" => None,
        "email.policy.EmailPolicy.__init__" => None,
        "email.policy.EmailPolicy.header_max_count" => Some(
            r####"Return the maximum allowed number of headers named 'name'.

        Called when a header is added to a Message object.  If the returned
        value is not 0 or None, and there are already a number of headers with
        the name 'name' equal to the value returned, a ValueError is raised.

        Because the default behavior of Message's __setitem__ is to append the
        value to the list of headers, it is easy to create duplicate headers
        without realizing it.  This method allows certain headers to be limited
        in the number of instances of that header that may be added to a
        Message programmatically.  (The limit is not observed by the parser,
        which will faithfully produce as many headers as exist in the message
        being parsed.)

        The default implementation returns None for all header names.
        The implementation for this class returns the max_count attribute from
        the specialized header class that would be used to construct a header
        of type 'name'.
        "####,
        ),
        "email.policy.EmailPolicy.header_source_parse" => Some(
            r####"Given a list of linesep terminated strings constituting the lines of
        a single header, return the (name, value) tuple that should be stored
        in the model.  The input lines should retain their terminating linesep
        characters.  The lines passed in by the email package may contain
        surrogateescaped binary data.
        The name is parsed as everything up to the ':' and returned unmodified.
        The value is determined by stripping leading whitespace off the
        remainder of the first line, joining all subsequent lines together, and
        stripping any trailing carriage return or linefeed characters.  (This
        is the same as Compat32).

        "####,
        ),
        "email.policy.EmailPolicy.header_store_parse" => Some(
            r####"Given the header name and the value provided by the application
        program, return the (name, value) that should be stored in the model.
        The name is returned unchanged.  If the input value has a 'name'
        attribute and it matches the name ignoring case, the value is returned
        unchanged.  Otherwise the name and value are passed to header_factory
        method, and the resulting custom header object is returned as the
        value.  In this case a ValueError is raised if the input value contains
        CR or LF characters.

        "####,
        ),
        "email.policy.EmailPolicy.header_fetch_parse" => Some(
            r####"Given the header name and the value from the model, return the value
        to be returned to the application program that is requesting that
        header.  The value passed in by the email package may contain
        surrogateescaped binary data if the lines were parsed by a BytesParser.
        The returned value should not contain any surrogateescaped data.

        If the value has a 'name' attribute, it is returned to unmodified.
        Otherwise the name and the value with any linesep characters removed
        are passed to the header_factory method, and the resulting custom
        header object is returned.  Any surrogateescaped bytes get turned
        into the unicode unknown-character glyph.

        "####,
        ),
        "email.policy.EmailPolicy.fold" => Some(
            r####"Given the header name and the value from the model, return a string
        containing linesep characters that implement the folding of the header
        according to the policy controls.  The value passed in by the email
        package may contain surrogateescaped binary data if the lines were
        parsed by a BytesParser.  The returned value should not contain any
        surrogateescaped data.

        Header folding is controlled by the refold_source policy setting.  A
        value is considered to be a 'source value' if and only if it does not
        have a 'name' attribute (having a 'name' attribute means it is a header
        object of some sort).  If a source value needs to be refolded according
        to the policy, it is converted into a custom header object by passing
        the name and the value with any linesep characters removed to the
        header_factory method.  Folding of a custom header object is done by
        calling its fold method with the current policy.

        Source values are split into lines using splitlines.  If the value is
        not to be refolded, the lines are rejoined using the linesep from the
        policy and returned.  The exception is lines containing non-ascii
        binary data.  In that case the value is refolded regardless of the
        refold_source setting, which causes the binary data to be CTE encoded
        using the unknown-8bit charset.

        "####,
        ),
        "email.policy.EmailPolicy.fold_binary" => Some(
            r####"Given the header name and the value from the model, return binary
        data containing linesep characters that implement the folding of the
        header according to the policy controls.  The value passed in by the
        email package may contain surrogateescaped binary data.

        The same as fold if cte_type is 7bit, except that the returned value is
        bytes.

        If cte_type is 8bit, non-ASCII binary data is converted back into
        bytes.  Headers with binary data are not refolded, regardless of the
        refold_header setting, since there is no way to know whether the binary
        data consists of single byte characters or multibyte characters.

        If utf8 is true, headers are encoded to utf8, otherwise to ascii with
        non-ASCII unicode rendered as encoded words.

        "####,
        ),
        "email.policy.EmailPolicy._fold" => None,
        _ => return None,
    })
}

/// `__text_signature__` of each callable, as `inspect.signature` reports it.
pub(crate) fn text_signature(registry_key: &str) -> Option<&'static str> {
    Some(match registry_key {
        "email._policybase._append_doc" => "(doc, added_doc)",
        "email._policybase._extend_docstrings" => "(cls)",
        "email._policybase._PolicyBase.__init__" => "(self, **kw)",
        "email._policybase._PolicyBase.__repr__" => "(self)",
        "email._policybase._PolicyBase.clone" => "(self, **kw)",
        "email._policybase._PolicyBase.__setattr__" => "(self, name, value)",
        "email._policybase._PolicyBase.__add__" => "(self, other)",
        "email._policybase.Policy.handle_defect" => "(self, obj, defect)",
        "email._policybase.Policy.register_defect" => "(self, obj, defect)",
        "email._policybase.Policy.header_max_count" => "(self, name)",
        "email._policybase.Policy.header_source_parse" => "(self, sourcelines)",
        "email._policybase.Policy.header_store_parse" => "(self, name, value)",
        "email._policybase.Policy.header_fetch_parse" => "(self, name, value)",
        "email._policybase.Policy.fold" => "(self, name, value)",
        "email._policybase.Policy.fold_binary" => "(self, name, value)",
        "email._policybase.Compat32._sanitize_header" => "(self, name, value)",
        "email._policybase.Compat32.header_source_parse" => "(self, sourcelines)",
        "email._policybase.Compat32.header_store_parse" => "(self, name, value)",
        "email._policybase.Compat32.header_fetch_parse" => "(self, name, value)",
        "email._policybase.Compat32.fold" => "(self, name, value)",
        "email._policybase.Compat32.fold_binary" => "(self, name, value)",
        "email._policybase.Compat32._fold" => "(self, name, value, sanitize)",
        "email.policy.EmailPolicy.__init__" => "(self, **kw)",
        "email.policy.EmailPolicy.header_max_count" => "(self, name)",
        "email.policy.EmailPolicy.header_source_parse" => "(self, sourcelines)",
        "email.policy.EmailPolicy.header_store_parse" => "(self, name, value)",
        "email.policy.EmailPolicy.header_fetch_parse" => "(self, name, value)",
        "email.policy.EmailPolicy.fold" => "(self, name, value)",
        "email.policy.EmailPolicy.fold_binary" => "(self, name, value)",
        "email.policy.EmailPolicy._fold" => "(self, name, value, refold_binary=False)",
        _ => return None,
    })
}
