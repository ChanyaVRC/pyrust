//! CPython 3.12.3's docstrings for `socket` (`Lib/socket.py`), read back by
//! `__doc__` (generated from the interpreter itself).

pub(super) const MODULE_DOC: &str = r#"This module provides socket operations and some related functions.
On Unix, it supports IP (Internet Protocol) and Unix domain sockets.
On other systems, it only supports IP. Functions specific for a
socket are available as methods of the socket object.

Functions:

socket() -- create a new socket object
socketpair() -- create a pair of new socket objects [*]
fromfd() -- create a socket object from an open file descriptor [*]
send_fds() -- Send file descriptor to the socket.
recv_fds() -- Receive file descriptors from the socket.
fromshare() -- create a socket object from data received from socket.share() [*]
gethostname() -- return the current hostname
gethostbyname() -- map a hostname to its IP number
gethostbyaddr() -- map an IP number or hostname to DNS info
getservbyname() -- map a service name and a protocol name to a port number
getprotobyname() -- map a protocol name (e.g. 'tcp') to a number
ntohs(), ntohl() -- convert 16, 32 bit int from network to host byte order
htons(), htonl() -- convert 16, 32 bit int from host to network byte order
inet_aton() -- convert IP addr string (123.45.67.89) to 32-bit packed format
inet_ntoa() -- convert 32-bit packed format IP to string (123.45.67.89)
socket.getdefaulttimeout() -- get the default timeout value
socket.setdefaulttimeout() -- set the default timeout value
create_connection() -- connects to an address, with an optional timeout and
                       optional source address.
create_server() -- create a TCP socket and bind it to a specified address.

 [*] not available on all platforms!

Special objects:

SocketType -- type object for socket objects
error -- exception raised for I/O errors
has_ipv6 -- boolean value indicating if IPv6 is supported

IntEnum constants:

AF_INET, AF_UNIX -- socket domains (first argument to socket() call)
SOCK_STREAM, SOCK_DGRAM, SOCK_RAW -- socket types (second argument)

Integer constants:

Many other constants may be defined; these may be used in calls to
the setsockopt() and getsockopt() methods.
"#;

pub(super) const SOCKET_DOC: &str = r#"A subclass of _socket.socket adding the makefile() method."#;

pub(super) const SOCKET_IO_DOC: &str = r#"Raw I/O implementation for stream sockets.

    This class supports the makefile() method on sockets.  It provides
    the raw I/O interface on top of a socket object.
    "#;

/// The docstring of a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("socket.")?;
    Some(match name {
        "getfqdn" => Some(
            r#"Get fully qualified domain name from name.

    An empty argument is interpreted as meaning the local host.

    First the hostname returned by gethostbyaddr() is checked, then
    possibly existing aliases. In case no FQDN is available and `name`
    was given, it is returned unchanged. If `name` was empty, '0.0.0.0' or '::',
    hostname from gethostname() is returned.
    "#,
        ),
        "create_connection" => Some(
            r#"Connect to *address* and return the socket object.

    Convenience function.  Connect to *address* (a 2-tuple ``(host,
    port)``) and return the socket object.  Passing the optional
    *timeout* parameter will set the timeout on the socket instance
    before attempting to connect.  If no *timeout* is supplied, the
    global default timeout setting returned by :func:`getdefaulttimeout`
    is used.  If *source_address* is set it must be a tuple of (host, port)
    for the socket to bind as a source address before making the connection.
    A host of '' or port 0 tells the OS to use the default. When a connection
    cannot be created, raises the last error if *all_errors* is False,
    and an ExceptionGroup of all errors if *all_errors* is True.
    "#,
        ),
        "has_dualstack_ipv6" => Some(
            r#"Return True if the platform supports creating a SOCK_STREAM socket
    which can handle both AF_INET and AF_INET6 (IPv4 / IPv6) connections.
    "#,
        ),
        "create_server" => Some(
            r#"Convenience function which creates a SOCK_STREAM type socket
    bound to *address* (a 2-tuple (host, port)) and return the socket
    object.

    *family* should be either AF_INET or AF_INET6.
    *backlog* is the queue size passed to socket.listen().
    *reuse_port* dictates whether to use the SO_REUSEPORT socket option.
    *dualstack_ipv6*: if true and the platform supports it, it will
    create an AF_INET6 socket able to accept both IPv4 or IPv6
    connections. When false it will explicitly disable this option on
    platforms that enable it by default (e.g. Linux).

    >>> with create_server(('', 8000)) as server:
    ...     while True:
    ...         conn, addr = server.accept()
    ...         # handle new connection
    "#,
        ),
        "getaddrinfo" => Some(
            r#"Resolve host and port into list of address info entries.

    Translate the host/port argument into a sequence of 5-tuples that contain
    all the necessary arguments for creating a socket connected to that service.
    host is a domain name, a string representation of an IPv4/v6 address or
    None. port is a string service name such as 'http', a numeric port number or
    None. By passing None as the value of host and port, you can pass NULL to
    the underlying C API.

    The family, type and proto arguments can be optionally specified in order to
    narrow the list of addresses returned. Passing zero as a value for each of
    these arguments selects the full range of results.
    "#,
        ),
        "fromfd" => Some(
            r#" fromfd(fd, family, type[, proto]) -> socket object

    Create a socket object from a duplicate of the given file
    descriptor.  The remaining arguments are the same as for socket().
    "#,
        ),
        "fromshare" => Some(
            r#" fromshare(info) -> socket object

        Create a socket object from the bytes object returned by
        socket.share(pid).
        "#,
        ),
        "socketpair" => Some(
            r#"socketpair([family[, type[, proto]]]) -> (socket object, socket object)
Create a pair of socket objects from the sockets returned by the platform
socketpair() function.
The arguments are the same as for socket() except the default family is AF_UNIX
if defined on the platform; otherwise, the default is AF_INET.
"#,
        ),
        "_intenum_converter" => Some(
            r#"Convert a numeric family value to an IntEnum member.

    If it's not a known member, return the numeric value itself.
    "#,
        ),
        "socket.__init__" => None,
        "socket.__enter__" => None,
        "socket.__exit__" => None,
        "socket.__repr__" => Some(
            r#"Wrap __repr__() to reveal the real class name and socket
        address(es).
        "#,
        ),
        "socket.__getstate__" => None,
        "socket.dup" => Some(
            r#"dup() -> socket object

        Duplicate the socket. Return a new socket object connected to the same
        system resource. The new socket is non-inheritable.
        "#,
        ),
        "socket.accept" => Some(
            r#"accept() -> (socket object, address info)

        Wait for an incoming connection.  Return a new socket
        representing the connection, and the address of the client.
        For IP sockets, the address info is a pair (hostaddr, port).
        "#,
        ),
        "socket.makefile" => Some(
            r#"makefile(...) -> an I/O stream connected to the socket

        The arguments are as for io.open() after the filename, except the only
        supported mode values are 'r' (default), 'w' and 'b'.
        "#,
        ),
        "socket._sendfile_use_sendfile" => None,
        "socket._sendfile_use_send" => None,
        "socket._check_sendfile_params" => None,
        "socket.sendfile" => Some(
            r#"sendfile(file[, offset[, count]]) -> sent

        Send a file until EOF is reached by using high-performance
        os.sendfile() and return the total number of bytes which
        were sent.
        *file* must be a regular file object opened in binary mode.
        If os.sendfile() is not available (e.g. Windows) or file is
        not a regular file socket.send() will be used instead.
        *offset* tells from where to start reading the file.
        If specified, *count* is the total number of bytes to transmit
        as opposed to sending the file until EOF is reached.
        File position is updated on return or also in case of error in
        which case file.tell() can be used to figure out the number of
        bytes which were sent.
        The socket must be of SOCK_STREAM type.
        Non-blocking sockets are not supported.
        "#,
        ),
        "socket._decref_socketios" => None,
        "socket._real_close" => None,
        "socket.close" => None,
        "socket.detach" => Some(
            r#"detach() -> file descriptor

        Close the socket object without closing the underlying file descriptor.
        The object cannot be used after this call, but the file descriptor
        can be reused for other purposes.  The file descriptor is returned.
        "#,
        ),
        "socket.get_inheritable" => Some(r#"Get the inheritable flag of the socket"#),
        "socket.set_inheritable" => Some(r#"Set the inheritable flag of the socket"#),
        "SocketIO.__init__" => None,
        "SocketIO.readinto" => Some(
            r#"Read up to len(b) bytes into the writable buffer *b* and return
        the number of bytes read.  If the socket is non-blocking and no bytes
        are available, None is returned.

        If *b* is non-empty, a 0 return value indicates that the connection
        was shutdown at the other end.
        "#,
        ),
        "SocketIO.write" => Some(
            r#"Write the given bytes or bytearray object *b* to the socket
        and return the number of bytes written.  This can be less than
        len(b) if not all data could be written.  If the socket is
        non-blocking and no bytes could be written None is returned.
        "#,
        ),
        "SocketIO.readable" => Some(
            r#"True if the SocketIO is open for reading.
        "#,
        ),
        "SocketIO.writable" => Some(
            r#"True if the SocketIO is open for writing.
        "#,
        ),
        "SocketIO.seekable" => Some(
            r#"True if the SocketIO is open for seeking.
        "#,
        ),
        "SocketIO.fileno" => Some(
            r#"Return the file descriptor of the underlying socket.
        "#,
        ),
        "SocketIO.close" => Some(
            r#"Close the SocketIO object.  This doesn't close the underlying
        socket, except if all references to it have disappeared.
        "#,
        ),
        _ => return None,
    })
}
