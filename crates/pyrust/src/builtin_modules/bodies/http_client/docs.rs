//! CPython 3.12.3's docstrings for `http.client` (`Lib/http/client.py`),
//! read back by `__doc__`.

pub(super) const MODULE_DOC: &str = r#"HTTP/1.1 client library

<intro stuff goes here>
<other stuff, too>

HTTPConnection goes through a number of "states", which define when a client
may legally make another request or fetch the response for a particular
request. This diagram details these state transitions:

    (null)
      |
      | HTTPConnection()
      v
    Idle
      |
      | putrequest()
      v
    Request-started
      |
      | ( putheader() )*  endheaders()
      v
    Request-sent
      |\_____________________________
      |                              | getresponse() raises
      | response = getresponse()     | ConnectionError
      v                              v
    Unread-response                Idle
    [Response-headers-read]
      |\____________________
      |                     |
      | response.read()     | putrequest()
      v                     v
    Idle                  Req-started-unread-response
                     ______/|
                   /        |
   response.read() |        | ( putheader() )*  endheaders()
                   v        v
       Request-started    Req-sent-unread-response
                            |
                            | response.read()
                            v
                          Request-sent

This diagram presents the following rules:
  -- a second request may not be started until {response-headers-read}
  -- a response [object] cannot be retrieved until {request-sent}
  -- there is no differentiation between an unread response body and a
     partially read response body

Note: this enforcement is applied by the HTTPConnection class. The
      HTTPResponse class does not enforce this state machine, which
      implies sophisticated clients may accelerate the request/response
      pipeline. Caution should be taken, though: accelerating the states
      beyond the above pattern may imply knowledge of the server's
      connection-close behavior for certain requests. For example, it
      is impossible to tell whether the server will close the connection
      UNTIL the response headers have been read; this means that further
      requests cannot be placed into the pipeline until it is known that
      the server will NOT be closing the connection.

Logical State                  __state            __response
-------------                  -------            ----------
Idle                           _CS_IDLE           None
Request-started                _CS_REQ_STARTED    None
Request-sent                   _CS_REQ_SENT       None
Unread-response                _CS_IDLE           <response_class>
Req-started-unread-response    _CS_REQ_STARTED    <response_class>
Req-sent-unread-response       _CS_REQ_SENT       <response_class>
"#;

/// `HTTPMessage.__doc__` is `None`.
pub(super) const HTTP_MESSAGE_DOC: Option<&str> = None;

/// `HTTPResponse.__doc__` is `None`.
pub(super) const HTTP_RESPONSE_DOC: Option<&str> = None;

/// `HTTPConnection.__doc__` is `None`.
pub(super) const HTTP_CONNECTION_DOC: Option<&str> = None;

pub(super) const HTTPS_CONNECTION_DOC: Option<&str> =
    Some(r#"This class allows communication via SSL."#);

/// `HTTPException.__doc__` is `None`.
pub(super) const HTTP_EXCEPTION_DOC: Option<&str> = None;

/// `NotConnected.__doc__` is `None`.
pub(super) const NOT_CONNECTED_DOC: Option<&str> = None;

/// `InvalidURL.__doc__` is `None`.
pub(super) const INVALID_URL_DOC: Option<&str> = None;

/// `UnknownProtocol.__doc__` is `None`.
pub(super) const UNKNOWN_PROTOCOL_DOC: Option<&str> = None;

/// `UnknownTransferEncoding.__doc__` is `None`.
pub(super) const UNKNOWN_TRANSFER_ENCODING_DOC: Option<&str> = None;

/// `UnimplementedFileMode.__doc__` is `None`.
pub(super) const UNIMPLEMENTED_FILE_MODE_DOC: Option<&str> = None;

/// `IncompleteRead.__doc__` is `None`.
pub(super) const INCOMPLETE_READ_DOC: Option<&str> = None;

/// `ImproperConnectionState.__doc__` is `None`.
pub(super) const IMPROPER_CONNECTION_STATE_DOC: Option<&str> = None;

/// `CannotSendRequest.__doc__` is `None`.
pub(super) const CANNOT_SEND_REQUEST_DOC: Option<&str> = None;

/// `CannotSendHeader.__doc__` is `None`.
pub(super) const CANNOT_SEND_HEADER_DOC: Option<&str> = None;

/// `ResponseNotReady.__doc__` is `None`.
pub(super) const RESPONSE_NOT_READY_DOC: Option<&str> = None;

/// `BadStatusLine.__doc__` is `None`.
pub(super) const BAD_STATUS_LINE_DOC: Option<&str> = None;

/// `LineTooLong.__doc__` is `None`.
pub(super) const LINE_TOO_LONG_DOC: Option<&str> = None;

/// `RemoteDisconnected.__doc__` is `None`.
pub(super) const REMOTE_DISCONNECTED_DOC: Option<&str> = None;

/// The docstring of a native `http.client` callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("http.client.")?;
    Some(match name {
        "_encode" => Some(r#"Call data.encode("latin-1") but show a better error message."#),
        "_strip_ipv6_iface" => Some(r#"Remove interface scope from IPv6 address."#),
        "_read_headers" => Some(
            r#"Reads potential header lines into a list from a file pointer.

    Length of line is limited by _MAXLINE, and number of
    headers is limited by _MAXHEADERS.
    "#,
        ),
        "_parse_header_lines" => Some(
            r#"
    Parses only RFC2822 headers from header lines.

    email Parser wants to see strings rather than bytes.
    But a TextIOWrapper around self.rfile would buffer too many bytes
    from the stream, bytes which we later need to read as bytes.
    So we read the correct bytes here, as bytes, for email Parser
    to parse.

    "#,
        ),
        "parse_headers" => Some(r#"Parses only RFC2822 headers from a file pointer."#),
        "HTTPMessage.getallmatchingheaders" => Some(
            r#"Find all header lines matching a given header name.

        Look through the list of headers and find all lines matching a given
        header name (and their continuation lines).  A list of the lines is
        returned, without interpretation.  If the header does not occur, an
        empty list is returned.  If the header occurs multiple times, all
        occurrences are returned.  Case is not important in the header name.

        "#,
        ),
        "HTTPResponse.readable" => Some(r#"Always returns True"#),
        "HTTPResponse.isclosed" => Some(r#"True if the connection is closed."#),
        "HTTPResponse.read" => {
            Some(r#"Read and return the response body, or up to the next amt bytes."#)
        }
        "HTTPResponse.readinto" => Some(
            r#"Read up to len(b) bytes into bytearray b and return the number
        of bytes read.
        "#,
        ),
        "HTTPResponse._safe_read" => Some(
            r#"Read the number of bytes requested.

        This function should be used when <amt> bytes "should" be present for
        reading. If the bytes are truly not available (due to EOF), then the
        IncompleteRead exception can be used to detect the problem.
        "#,
        ),
        "HTTPResponse._safe_readinto" => {
            Some(r#"Same as _safe_read, but for reading into a buffer."#)
        }
        "HTTPResponse.read1" => Some(
            r#"Read with at most one underlying system call.  If at least one
        byte is buffered, return that instead.
        "#,
        ),
        "HTTPResponse.getheader" => Some(
            r#"Returns the value of the header matching *name*.

        If there are multiple matching headers, the values are
        combined into a single string separated by commas and spaces.

        If no matching header is found, returns *default* or None if
        the *default* is not specified.

        If the headers are unknown, raises http.client.ResponseNotReady.

        "#,
        ),
        "HTTPResponse.getheaders" => Some(r#"Return list of (header, value) tuples."#),
        "HTTPResponse.info" => Some(
            r#"Returns an instance of the class mimetools.Message containing
        meta-information associated with the URL.

        When the method is HTTP, these headers are those returned by
        the server at the head of the retrieved HTML page (including
        Content-Length and Content-Type).

        When the method is FTP, a Content-Length header will be
        present if (as is now usual) the server passed back a file
        length in response to the FTP retrieval request. A
        Content-Type header will be present if the MIME type can be
        guessed.

        When the method is local-file, returned headers will include
        a Date representing the file's last-modified time, a
        Content-Length giving file size, and a Content-Type
        containing a guess at the file's type. See also the
        description of the mimetools module.

        "#,
        ),
        "HTTPResponse.geturl" => Some(
            r#"Return the real URL of the page.

        In some cases, the HTTP server redirects a client to another
        URL. The urlopen() function handles this transparently, but in
        some cases the caller needs to know which URL the client was
        redirected to. The geturl() method can be used to get at this
        redirected URL.

        "#,
        ),
        "HTTPResponse.getcode" => Some(
            r#"Return the HTTP status code that was sent with the response,
        or None if the URL is not an HTTP URL.

        "#,
        ),
        "HTTPConnection._is_textIO" => Some(
            r#"Test whether a file-like object is a text or a binary stream.
        "#,
        ),
        "HTTPConnection._get_content_length" => Some(
            r#"Get the content-length based on the body.

        If the body is None, we set Content-Length: 0 for methods that expect
        a body (RFC 7230, Section 3.3.2). We also set the Content-Length for
        any method if the body is a str or bytes-like object and not a file.
        "#,
        ),
        "HTTPConnection.set_tunnel" => Some(
            r#"Set up host and port for HTTP CONNECT tunnelling.

        In a connection that uses HTTP CONNECT tunnelling, the host passed to
        the constructor is used as a proxy server that relays all communication
        to the endpoint passed to `set_tunnel`. This done by sending an HTTP
        CONNECT request to the proxy server when the connection is established.

        This method must be called before the HTTP connection has been
        established.

        The headers argument should be a mapping of extra HTTP headers to send
        with the CONNECT request.

        As HTTP/1.1 is used for HTTP CONNECT tunnelling request, as per the RFC
        (https://tools.ietf.org/html/rfc7231#section-4.3.6), a HTTP Host:
        header must be provided, matching the authority-form of the request
        target provided as the destination for the CONNECT request. If a
        HTTP Host: header is not provided via the headers argument, one
        is generated and transmitted automatically.
        "#,
        ),
        "HTTPConnection.get_proxy_response_headers" => Some(
            r#"
        Returns a dictionary with the headers of the response
        received from the proxy server to the CONNECT request
        sent to set the tunnel.

        If the CONNECT request was not sent, the method returns None.
        "#,
        ),
        "HTTPConnection.connect" => Some(r#"Connect to the host and port specified in __init__."#),
        "HTTPConnection.close" => Some(r#"Close the connection to the HTTP server."#),
        "HTTPConnection.send" => Some(
            r#"Send `data' to the server.
        ``data`` can be a string object, a bytes object, an array object, a
        file-like object that supports a .read() method, or an iterable object.
        "#,
        ),
        "HTTPConnection._output" => Some(
            r#"Add a line of output to the current request buffer.

        Assumes that the line does *not* end with \r\n.
        "#,
        ),
        "HTTPConnection._send_output" => Some(
            r#"Send the currently buffered request and clear the buffer.

        Appends an extra \r\n to the buffer.
        A message_body may be specified, to be appended to the request.
        "#,
        ),
        "HTTPConnection.putrequest" => Some(
            r#"Send a request to the server.

        `method' specifies an HTTP request method, e.g. 'GET'.
        `url' specifies the object being requested, e.g. '/index.html'.
        `skip_host' if True does not add automatically a 'Host:' header
        `skip_accept_encoding' if True does not add automatically an
           'Accept-Encoding:' header
        "#,
        ),
        "HTTPConnection._validate_method" => Some(r#"Validate a method name for putrequest."#),
        "HTTPConnection._validate_path" => Some(r#"Validate a url for putrequest."#),
        "HTTPConnection._validate_host" => {
            Some(r#"Validate a host so it doesn't contain control characters."#)
        }
        "HTTPConnection.putheader" => Some(
            r#"Send a request header line to the server.

        For example: h.putheader('Accept', 'text/html')
        "#,
        ),
        "HTTPConnection.endheaders" => Some(
            r#"Indicate that the last header line has been sent to the server.

        This method sends the request to the server.  The optional message_body
        argument can be used to pass a message body associated with the
        request.
        "#,
        ),
        "HTTPConnection.request" => Some(r#"Send a complete request to the server."#),
        "HTTPConnection.getresponse" => Some(
            r#"Get the response from the server.

        If the HTTPConnection is in the correct state, returns an
        instance of HTTPResponse or of whatever object is returned by
        the response_class variable.

        If a request has not been sent or if a previous response has
        not be handled, ResponseNotReady is raised.  If the HTTP
        response indicates that the connection should be closed, then
        it will be closed before the response is returned.  When the
        connection is closed, the underlying socket is closed.
        "#,
        ),
        "HTTPSConnection.connect" => Some(r#"Connect to a host on a given (SSL) port."#),
        "_create_https_context"
        | "HTTPResponse.__init__"
        | "HTTPResponse._read_status"
        | "HTTPResponse.begin"
        | "HTTPResponse._check_close"
        | "HTTPResponse._close_conn"
        | "HTTPResponse.close"
        | "HTTPResponse.flush"
        | "HTTPResponse._read_next_chunk_size"
        | "HTTPResponse._read_and_discard_trailer"
        | "HTTPResponse._get_chunk_left"
        | "HTTPResponse._read_chunked"
        | "HTTPResponse._readinto_chunked"
        | "HTTPResponse.peek"
        | "HTTPResponse.readline"
        | "HTTPResponse._read1_chunked"
        | "HTTPResponse._peek_chunked"
        | "HTTPResponse.fileno"
        | "HTTPResponse.__iter__"
        | "HTTPConnection.__init__"
        | "HTTPConnection._get_hostport"
        | "HTTPConnection.set_debuglevel"
        | "HTTPConnection._wrap_ipv6"
        | "HTTPConnection._tunnel"
        | "HTTPConnection._read_readable"
        | "HTTPConnection._encode_request"
        | "HTTPConnection._send_request"
        | "HTTPSConnection.__init__"
        | "IncompleteRead.__init__"
        | "IncompleteRead.__repr__"
        | "UnknownProtocol.__init__"
        | "BadStatusLine.__init__"
        | "LineTooLong.__init__"
        | "RemoteDisconnected.__init__" => None,
        _ => return None,
    })
}
