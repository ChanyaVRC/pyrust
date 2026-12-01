//! CPython 3.12.3's docstrings and signatures for `email.message`
//! (`Lib/email/message.py`), read back by `__doc__` and
//! `__text_signature__`.  Generated from the live 3.12.3 objects.

/// The module docstring.
pub(crate) const MODULE_DOC: &str = r##"Basic message object for the email package object model."##;

/// The docstring of `Message`.
pub(crate) const MESSAGE_DOC: &str = r##"Basic message object.

    A message object is defined as something that has a bunch of RFC 2822
    headers and a payload.  It may optionally have an envelope header
    (a.k.a. Unix-From or From_ header).  If the message is a container (i.e. a
    multipart or a message/rfc822), then the payload is a list of Message
    objects, otherwise it is a string.

    Message objects implement part of the `mapping' interface, which assumes
    there is exactly one occurrence of the header per message.  Some headers
    do in fact appear multiple times (e.g. Received) and for those headers,
    you must use the explicit API to set or get all the headers.  Not all of
    the mapping methods are implemented.
    "##;

/// The docstring of a native callable of the module, by registry name.
pub(crate) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("email.message.")?;
    Some(match name {
        "_splitparam" => None,
        "_formatparam" => Some(
            r##"Convenience function to format and return a key=value pair.

    This will quote the value if needed or if quote is true.  If value is a
    three tuple (charset, language, value), it will be encoded according
    to RFC2231 rules.  If it contains non-ascii characters it will likewise
    be encoded according to RFC2231 rules, using the utf-8 charset and
    a null language.
    "##,
        ),
        "_parseparam" => None,
        "_unquotevalue" => None,
        "_decode_uu" => Some(r##"Decode uuencoded data."##),
        "decode_b" => None,
        "Message.__init__" => None,
        "Message.__str__" => Some(
            r##"Return the entire formatted message as a string.
        "##,
        ),
        "Message.as_string" => Some(
            r##"Return the entire formatted message as a string.

        Optional 'unixfrom', when true, means include the Unix From_ envelope
        header.  For backward compatibility reasons, if maxheaderlen is
        not specified it defaults to 0, so you must override it explicitly
        if you want a different maxheaderlen.  'policy' is passed to the
        Generator instance used to serialize the message; if it is not
        specified the policy associated with the message instance is used.

        If the message object contains binary data that is not encoded
        according to RFC standards, the non-compliant data will be replaced by
        unicode "unknown character" code points.
        "##,
        ),
        "Message.__bytes__" => Some(
            r##"Return the entire formatted message as a bytes object.
        "##,
        ),
        "Message.as_bytes" => Some(
            r##"Return the entire formatted message as a bytes object.

        Optional 'unixfrom', when true, means include the Unix From_ envelope
        header.  'policy' is passed to the BytesGenerator instance used to
        serialize the message; if not specified the policy associated with
        the message instance is used.
        "##,
        ),
        "Message.is_multipart" => {
            Some(r##"Return True if the message consists of multiple parts."##)
        }
        "Message.set_unixfrom" => None,
        "Message.get_unixfrom" => None,
        "Message.attach" => Some(
            r##"Add the given payload to the current payload.

        The current payload will always be a list of objects after this method
        is called.  If you want to set the payload to a scalar object, use
        set_payload() instead.
        "##,
        ),
        "Message.get_payload" => Some(
            r##"Return a reference to the payload.

        The payload will either be a list object or a string.  If you mutate
        the list object, you modify the message's payload in place.  Optional
        i returns that index into the payload.

        Optional decode is a flag indicating whether the payload should be
        decoded or not, according to the Content-Transfer-Encoding header
        (default is False).

        When True and the message is not a multipart, the payload will be
        decoded if this header's value is `quoted-printable' or `base64'.  If
        some other encoding is used, or the header is missing, or if the
        payload has bogus data (i.e. bogus base64 or uuencoded data), the
        payload is returned as-is.

        If the message is a multipart and the decode flag is True, then None
        is returned.
        "##,
        ),
        "Message.set_payload" => Some(
            r##"Set the payload to the given value.

        Optional charset sets the message's default character set.  See
        set_charset() for details.
        "##,
        ),
        "Message.set_charset" => Some(
            r##"Set the charset of the payload to a given character set.

        charset can be a Charset instance, a string naming a character set, or
        None.  If it is a string it will be converted to a Charset instance.
        If charset is None, the charset parameter will be removed from the
        Content-Type field.  Anything else will generate a TypeError.

        The message will be assumed to be of type text/* encoded with
        charset.input_charset.  It will be converted to charset.output_charset
        and encoded properly, if needed, when generating the plain text
        representation of the message.  MIME headers (MIME-Version,
        Content-Type, Content-Transfer-Encoding) will be added as needed.
        "##,
        ),
        "Message.get_charset" => Some(
            r##"Return the Charset instance associated with the message's payload.
        "##,
        ),
        "Message.__len__" => Some(r##"Return the total number of headers, including duplicates."##),
        "Message.__getitem__" => Some(
            r##"Get a header value.

        Return None if the header is missing instead of raising an exception.

        Note that if the header appeared multiple times, exactly which
        occurrence gets returned is undefined.  Use get_all() to get all
        the values matching a header field name.
        "##,
        ),
        "Message.__setitem__" => Some(
            r##"Set the value of a header.

        Note: this does not overwrite an existing header with the same field
        name.  Use __delitem__() first to delete any existing headers.
        "##,
        ),
        "Message.__delitem__" => Some(
            r##"Delete all occurrences of a header, if present.

        Does not raise an exception if the header is missing.
        "##,
        ),
        "Message.__contains__" => None,
        "Message.__iter__" => None,
        "Message.keys" => Some(
            r##"Return a list of all the message's header field names.

        These will be sorted in the order they appeared in the original
        message, or were added to the message, and may contain duplicates.
        Any fields deleted and re-inserted are always appended to the header
        list.
        "##,
        ),
        "Message.values" => Some(
            r##"Return a list of all the message's header values.

        These will be sorted in the order they appeared in the original
        message, or were added to the message, and may contain duplicates.
        Any fields deleted and re-inserted are always appended to the header
        list.
        "##,
        ),
        "Message.items" => Some(
            r##"Get all the message's header fields and values.

        These will be sorted in the order they appeared in the original
        message, or were added to the message, and may contain duplicates.
        Any fields deleted and re-inserted are always appended to the header
        list.
        "##,
        ),
        "Message.get" => Some(
            r##"Get a header value.

        Like __getitem__() but return failobj instead of None when the field
        is missing.
        "##,
        ),
        "Message.set_raw" => Some(
            r##"Store name and value in the model without modification.

        This is an "internal" API, intended only for use by a parser.
        "##,
        ),
        "Message.raw_items" => Some(
            r##"Return the (name, value) header pairs without modification.

        This is an "internal" API, intended only for use by a generator.
        "##,
        ),
        "Message.get_all" => Some(
            r##"Return a list of all the values for the named field.

        These will be sorted in the order they appeared in the original
        message, and may contain duplicates.  Any fields deleted and
        re-inserted are always appended to the header list.

        If no such fields exist, failobj is returned (defaults to None).
        "##,
        ),
        "Message.add_header" => Some(
            r##"Extended header setting.

        name is the header field to add.  keyword arguments can be used to set
        additional parameters for the header field, with underscores converted
        to dashes.  Normally the parameter will be added as key="value" unless
        value is None, in which case only the key will be added.  If a
        parameter value contains non-ASCII characters it can be specified as a
        three-tuple of (charset, language, value), in which case it will be
        encoded according to RFC2231 rules.  Otherwise it will be encoded using
        the utf-8 charset and a language of ''.

        Examples:

        msg.add_header('content-disposition', 'attachment', filename='bud.gif')
        msg.add_header('content-disposition', 'attachment',
                       filename=('utf-8', '', Fußballer.ppt'))
        msg.add_header('content-disposition', 'attachment',
                       filename='Fußballer.ppt'))
        "##,
        ),
        "Message.replace_header" => Some(
            r##"Replace a header.

        Replace the first matching header found in the message, retaining
        header order and case.  If no matching header was found, a KeyError is
        raised.
        "##,
        ),
        "Message.get_content_type" => Some(
            r##"Return the message's content type.

        The returned string is coerced to lower case of the form
        `maintype/subtype'.  If there was no Content-Type header in the
        message, the default type as given by get_default_type() will be
        returned.  Since according to RFC 2045, messages always have a default
        type this will always return a value.

        RFC 2045 defines a message's default type to be text/plain unless it
        appears inside a multipart/digest container, in which case it would be
        message/rfc822.
        "##,
        ),
        "Message.get_content_maintype" => Some(
            r##"Return the message's main content type.

        This is the `maintype' part of the string returned by
        get_content_type().
        "##,
        ),
        "Message.get_content_subtype" => Some(
            r##"Returns the message's sub-content type.

        This is the `subtype' part of the string returned by
        get_content_type().
        "##,
        ),
        "Message.get_default_type" => Some(
            r##"Return the `default' content type.

        Most messages have a default content type of text/plain, except for
        messages that are subparts of multipart/digest containers.  Such
        subparts have a default content type of message/rfc822.
        "##,
        ),
        "Message.set_default_type" => Some(
            r##"Set the `default' content type.

        ctype should be either "text/plain" or "message/rfc822", although this
        is not enforced.  The default content type is not stored in the
        Content-Type header.
        "##,
        ),
        "Message._get_params_preserve" => None,
        "Message.get_params" => Some(
            r##"Return the message's Content-Type parameters, as a list.

        The elements of the returned list are 2-tuples of key/value pairs, as
        split on the `=' sign.  The left hand side of the `=' is the key,
        while the right hand side is the value.  If there is no `=' sign in
        the parameter the value is the empty string.  The value is as
        described in the get_param() method.

        Optional failobj is the object to return if there is no Content-Type
        header.  Optional header is the header to search instead of
        Content-Type.  If unquote is True, the value is unquoted.
        "##,
        ),
        "Message.get_param" => Some(
            r##"Return the parameter value if found in the Content-Type header.

        Optional failobj is the object to return if there is no Content-Type
        header, or the Content-Type header has no such parameter.  Optional
        header is the header to search instead of Content-Type.

        Parameter keys are always compared case insensitively.  The return
        value can either be a string, or a 3-tuple if the parameter was RFC
        2231 encoded.  When it's a 3-tuple, the elements of the value are of
        the form (CHARSET, LANGUAGE, VALUE).  Note that both CHARSET and
        LANGUAGE can be None, in which case you should consider VALUE to be
        encoded in the us-ascii charset.  You can usually ignore LANGUAGE.
        The parameter value (either the returned string, or the VALUE item in
        the 3-tuple) is always unquoted, unless unquote is set to False.

        If your application doesn't care whether the parameter was RFC 2231
        encoded, it can turn the return value into a string as follows:

            rawparam = msg.get_param('foo')
            param = email.utils.collapse_rfc2231_value(rawparam)

        "##,
        ),
        "Message.set_param" => Some(
            r##"Set a parameter in the Content-Type header.

        If the parameter already exists in the header, its value will be
        replaced with the new value.

        If header is Content-Type and has not yet been defined for this
        message, it will be set to "text/plain" and the new parameter and
        value will be appended as per RFC 2045.

        An alternate header can be specified in the header argument, and all
        parameters will be quoted as necessary unless requote is False.

        If charset is specified, the parameter will be encoded according to RFC
        2231.  Optional language specifies the RFC 2231 language, defaulting
        to the empty string.  Both charset and language should be strings.
        "##,
        ),
        "Message.del_param" => Some(
            r##"Remove the given parameter completely from the Content-Type header.

        The header will be re-written in place without the parameter or its
        value. All values will be quoted as necessary unless requote is
        False.  Optional header specifies an alternative to the Content-Type
        header.
        "##,
        ),
        "Message.set_type" => Some(
            r##"Set the main type and subtype for the Content-Type header.

        type must be a string in the form "maintype/subtype", otherwise a
        ValueError is raised.

        This method replaces the Content-Type header, keeping all the
        parameters in place.  If requote is False, this leaves the existing
        header's quoting as is.  Otherwise, the parameters will be quoted (the
        default).

        An alternative header can be specified in the header argument.  When
        the Content-Type header is set, we'll always also add a MIME-Version
        header.
        "##,
        ),
        "Message.get_filename" => Some(
            r##"Return the filename associated with the payload if present.

        The filename is extracted from the Content-Disposition header's
        `filename' parameter, and it is unquoted.  If that header is missing
        the `filename' parameter, this method falls back to looking for the
        `name' parameter.
        "##,
        ),
        "Message.get_boundary" => Some(
            r##"Return the boundary associated with the payload if present.

        The boundary is extracted from the Content-Type header's `boundary'
        parameter, and it is unquoted.
        "##,
        ),
        "Message.set_boundary" => Some(
            r##"Set the boundary parameter in Content-Type to 'boundary'.

        This is subtly different than deleting the Content-Type header and
        adding a new one with a new boundary parameter via add_header().  The
        main difference is that using the set_boundary() method preserves the
        order of the Content-Type header in the original message.

        HeaderParseError is raised if the message has no Content-Type header.
        "##,
        ),
        "Message.get_content_charset" => Some(
            r##"Return the charset parameter of the Content-Type header.

        The returned string is always coerced to lower case.  If there is no
        Content-Type header, or if that header has no charset parameter,
        failobj is returned.
        "##,
        ),
        "Message.get_charsets" => Some(
            r##"Return a list containing the charset(s) used in this message.

        The returned list of items describes the Content-Type headers'
        charset parameter for this message and all the subparts in its
        payload.

        Each item will either be a string (the value of the charset parameter
        in the Content-Type header of that part) or the value of the
        'failobj' parameter (defaults to None), if the part does not have a
        main MIME type of "text", or the charset is not defined.

        The list will contain one string for each part of the message, plus
        one for the container message (i.e. self), so that a non-multipart
        message will still return a list of length 1.
        "##,
        ),
        "Message.get_content_disposition" => Some(
            r##"Return the message's content-disposition if it exists, or None.

        The return values can be either 'inline', 'attachment' or None
        according to the rfc2183.
        "##,
        ),
        "Message.walk" => Some(
            r##"Walk over the message tree, yielding each subpart.

    The walk is performed in depth-first order.  This method is a
    generator.
    "##,
        ),
        "MIMEPart.__init__" => None,
        "MIMEPart.as_string" => Some(
            r##"Return the entire formatted message as a string.

        Optional 'unixfrom', when true, means include the Unix From_ envelope
        header.  maxheaderlen is retained for backward compatibility with the
        base Message class, but defaults to None, meaning that the policy value
        for max_line_length controls the header maximum length.  'policy' is
        passed to the Generator instance used to serialize the message; if it
        is not specified the policy associated with the message instance is
        used.
        "##,
        ),
        "MIMEPart.__str__" => None,
        "MIMEPart.is_attachment" => None,
        "MIMEPart._find_body" => None,
        "MIMEPart.get_body" => Some(
            r##"Return best candidate mime part for display as 'body' of message.

        Do a depth first search, starting with self, looking for the first part
        matching each of the items in preferencelist, and return the part
        corresponding to the first item that has a match, or None if no items
        have a match.  If 'related' is not included in preferencelist, consider
        the root part of any multipart/related encountered as a candidate
        match.  Ignore parts with 'Content-Disposition: attachment'.
        "##,
        ),
        "MIMEPart.iter_attachments" => Some(
            r##"Return an iterator over the non-main parts of a multipart.

        Skip the first of each occurrence of text/plain, text/html,
        multipart/related, or multipart/alternative in the multipart (unless
        they have a 'Content-Disposition: attachment' header) and include all
        remaining subparts in the returned iterator.  When applied to a
        multipart/related, return all parts except the root part.  Return an
        empty iterator when applied to a multipart/alternative or a
        non-multipart.
        "##,
        ),
        "MIMEPart.iter_parts" => Some(
            r##"Return an iterator over all immediate subparts of a multipart.

        Return an empty iterator for a non-multipart.
        "##,
        ),
        "MIMEPart.get_content" => None,
        "MIMEPart.set_content" => None,
        "MIMEPart._make_multipart" => None,
        "MIMEPart.make_related" => None,
        "MIMEPart.make_alternative" => None,
        "MIMEPart.make_mixed" => None,
        "MIMEPart._add_multipart" => None,
        "MIMEPart.add_related" => None,
        "MIMEPart.add_alternative" => None,
        "MIMEPart.add_attachment" => None,
        "MIMEPart.clear" => None,
        "MIMEPart.clear_content" => None,
        "EmailMessage.set_content" => None,
        _ => return None,
    })
}

/// `__text_signature__` of each callable, as `inspect.signature` reports
/// the source's `def`.
pub(crate) fn text_signature(name: &str) -> Option<&'static str> {
    Some(match name {
        "_splitparam" => r##"(param)"##,
        "_formatparam" => r##"(param, value=None, quote=True)"##,
        "_parseparam" => r##"(s)"##,
        "_unquotevalue" => r##"(value)"##,
        "_decode_uu" => r##"(encoded)"##,
        "decode_b" => r##"(encoded)"##,
        // `(self, policy=Compat32())`: a default `inspect` cannot rebuild
        // from a text signature, so none is reported.
        "Message.__str__" => r##"(self)"##,
        "Message.as_string" => r##"(self, unixfrom=False, maxheaderlen=0, policy=None)"##,
        "Message.__bytes__" => r##"(self)"##,
        "Message.as_bytes" => r##"(self, unixfrom=False, policy=None)"##,
        "Message.is_multipart" => r##"(self)"##,
        "Message.set_unixfrom" => r##"(self, unixfrom)"##,
        "Message.get_unixfrom" => r##"(self)"##,
        "Message.attach" => r##"(self, payload)"##,
        "Message.get_payload" => r##"(self, i=None, decode=False)"##,
        "Message.set_payload" => r##"(self, payload, charset=None)"##,
        "Message.set_charset" => r##"(self, charset)"##,
        "Message.get_charset" => r##"(self)"##,
        "Message.__len__" => r##"(self)"##,
        "Message.__getitem__" => r##"(self, name)"##,
        "Message.__setitem__" => r##"(self, name, val)"##,
        "Message.__delitem__" => r##"(self, name)"##,
        "Message.__contains__" => r##"(self, name)"##,
        "Message.__iter__" => r##"(self)"##,
        "Message.keys" => r##"(self)"##,
        "Message.values" => r##"(self)"##,
        "Message.items" => r##"(self)"##,
        "Message.get" => r##"(self, name, failobj=None)"##,
        "Message.set_raw" => r##"(self, name, value)"##,
        "Message.raw_items" => r##"(self)"##,
        "Message.get_all" => r##"(self, name, failobj=None)"##,
        "Message.add_header" => r##"(self, _name, _value, **_params)"##,
        "Message.replace_header" => r##"(self, _name, _value)"##,
        "Message.get_content_type" => r##"(self)"##,
        "Message.get_content_maintype" => r##"(self)"##,
        "Message.get_content_subtype" => r##"(self)"##,
        "Message.get_default_type" => r##"(self)"##,
        "Message.set_default_type" => r##"(self, ctype)"##,
        "Message._get_params_preserve" => r##"(self, failobj, header)"##,
        "Message.get_params" => r##"(self, failobj=None, header='content-type', unquote=True)"##,
        "Message.get_param" => {
            r##"(self, param, failobj=None, header='content-type', unquote=True)"##
        }
        "Message.set_param" => {
            r##"(self, param, value, header='Content-Type', requote=True, charset=None, language='', replace=False)"##
        }
        "Message.del_param" => r##"(self, param, header='content-type', requote=True)"##,
        "Message.set_type" => r##"(self, type, header='Content-Type', requote=True)"##,
        "Message.get_filename" => r##"(self, failobj=None)"##,
        "Message.get_boundary" => r##"(self, failobj=None)"##,
        "Message.set_boundary" => r##"(self, boundary)"##,
        "Message.get_content_charset" => r##"(self, failobj=None)"##,
        "Message.get_charsets" => r##"(self, failobj=None)"##,
        "Message.get_content_disposition" => r##"(self)"##,
        "Message.walk" => r##"(self)"##,
        "MIMEPart.__init__" => r##"(self, policy=None)"##,
        "MIMEPart.as_string" => r##"(self, unixfrom=False, maxheaderlen=None, policy=None)"##,
        "MIMEPart.__str__" => r##"(self)"##,
        "MIMEPart.is_attachment" => r##"(self)"##,
        "MIMEPart._find_body" => r##"(self, part, preferencelist)"##,
        "MIMEPart.get_body" => r##"(self, preferencelist=('related', 'html', 'plain'))"##,
        "MIMEPart.iter_attachments" => r##"(self)"##,
        "MIMEPart.iter_parts" => r##"(self)"##,
        "MIMEPart.get_content" => r##"(self, *args, content_manager=None, **kw)"##,
        "MIMEPart.set_content" => r##"(self, *args, content_manager=None, **kw)"##,
        "MIMEPart._make_multipart" => r##"(self, subtype, disallowed_subtypes, boundary)"##,
        "MIMEPart.make_related" => r##"(self, boundary=None)"##,
        "MIMEPart.make_alternative" => r##"(self, boundary=None)"##,
        "MIMEPart.make_mixed" => r##"(self, boundary=None)"##,
        "MIMEPart._add_multipart" => r##"(self, _subtype, *args, _disp=None, **kw)"##,
        "MIMEPart.add_related" => r##"(self, *args, **kw)"##,
        "MIMEPart.add_alternative" => r##"(self, *args, **kw)"##,
        "MIMEPart.add_attachment" => r##"(self, *args, **kw)"##,
        "MIMEPart.clear" => r##"(self)"##,
        "MIMEPart.clear_content" => r##"(self)"##,
        "EmailMessage.set_content" => r##"(self, *args, **kw)"##,
        _ => return None,
    })
}
