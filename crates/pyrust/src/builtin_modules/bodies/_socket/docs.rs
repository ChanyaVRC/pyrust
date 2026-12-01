//! CPython 3.12.3's docstrings for `_socket` (`Modules/socketmodule.c`),
//! read back by `__doc__` (generated from the interpreter itself).

pub(super) const MODULE_DOC: &str = r#"Implementation module for socket operations.

See the socket module for documentation."#;

pub(super) const SOCKET_DOC: &str = r#"socket(family=AF_INET, type=SOCK_STREAM, proto=0) -> socket object
socket(family=-1, type=-1, proto=-1, fileno=None) -> socket object

Open a socket of the given type.  The family argument specifies the
address family; it defaults to AF_INET.  The type argument specifies
whether this is a stream (SOCK_STREAM, this is the default)
or datagram (SOCK_DGRAM) socket.  The protocol argument defaults to 0,
specifying the default protocol.  Keyword arguments are accepted.
The socket is created as non-inheritable.

When a fileno is passed in, family, type and proto are auto-detected,
unless they are explicitly set.

A socket object represents one endpoint of a network connection.

Methods of socket objects (keyword arguments not allowed):

_accept() -- accept connection, returning new socket fd and client address
bind(addr) -- bind the socket to a local address
close() -- close the socket
connect(addr) -- connect the socket to a remote address
connect_ex(addr) -- connect, return an error code instead of an exception
dup() -- return a new socket fd duplicated from fileno()
fileno() -- return underlying file descriptor
getpeername() -- return remote address [*]
getsockname() -- return local address
getsockopt(level, optname[, buflen]) -- get socket options
gettimeout() -- return timeout or None
listen([n]) -- start listening for incoming connections
recv(buflen[, flags]) -- receive data
recv_into(buffer[, nbytes[, flags]]) -- receive data (into a buffer)
recvfrom(buflen[, flags]) -- receive data and sender's address
recvfrom_into(buffer[, nbytes, [, flags])
  -- receive data and sender's address (into a buffer)
sendall(data[, flags]) -- send all data
send(data[, flags]) -- send data, may not send all of it
sendto(data[, flags], addr) -- send data to a given address
setblocking(bool) -- set or clear the blocking I/O flag
getblocking() -- return True if socket is blocking, False if non-blocking
setsockopt(level, optname, value[, optlen]) -- set socket options
settimeout(None | float) -- set or clear the timeout
shutdown(how) -- shut down traffic in one or both directions

 [*] not available on all platforms!"#;

/// The docstring of a native callable, by registry name.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let name = registry_key.strip_prefix("_socket.")?;
    Some(match name {
        "socket.__repr__" => Some(r#"Return repr(self)."#),
        "socket._accept" => Some(
            r#"_accept() -> (integer, address info)

Wait for an incoming connection.  Return a new socket file descriptor
representing the connection, and the address of the client.
For IP sockets, the address info is a pair (hostaddr, port)."#,
        ),
        "socket.bind" => Some(
            r#"bind(address)

Bind the socket to a local address.  For IP sockets, the address is a
pair (host, port); the host must refer to the local host. For raw packet
sockets the address is a tuple (ifname, proto [,pkttype [,hatype [,addr]]])"#,
        ),
        "socket.close" => Some(
            r#"close()

Close the socket.  It cannot be used after this call."#,
        ),
        "socket.connect" => Some(
            r#"connect(address)

Connect the socket to a remote address.  For IP sockets, the address
is a pair (host, port)."#,
        ),
        "socket.connect_ex" => Some(
            r#"connect_ex(address) -> errno

This is like connect(address), but returns an error code (the errno value)
instead of raising an exception when an error occurs."#,
        ),
        "socket.detach" => Some(
            r#"detach()

Close the socket object without closing the underlying file descriptor.
The object cannot be used after this call, but the file descriptor
can be reused for other purposes.  The file descriptor is returned."#,
        ),
        "socket.fileno" => Some(
            r#"fileno() -> integer

Return the integer file descriptor of the socket."#,
        ),
        "socket.getblocking" => Some(
            r#"getblocking()

Returns True if socket is in blocking mode, or False if it
is in non-blocking mode."#,
        ),
        "socket.getpeername" => Some(
            r#"getpeername() -> address info

Return the address of the remote endpoint.  For IP sockets, the address
info is a pair (hostaddr, port)."#,
        ),
        "socket.getsockname" => Some(
            r#"getsockname() -> address info

Return the address of the local endpoint. The format depends on the
address family. For IPv4 sockets, the address info is a pair
(hostaddr, port). For IPv6 sockets, the address info is a 4-tuple
(hostaddr, port, flowinfo, scope_id)."#,
        ),
        "socket.getsockopt" => Some(
            r#"getsockopt(level, option[, buffersize]) -> value

Get a socket option.  See the Unix manual for level and option.
If a nonzero buffersize argument is given, the return value is a
string of that length; otherwise it is an integer."#,
        ),
        "socket.gettimeout" => Some(
            r#"gettimeout() -> timeout

Returns the timeout in seconds (float) associated with socket
operations. A timeout of None indicates that timeouts on socket
operations are disabled."#,
        ),
        "socket.ioctl" => Some(
            r#"ioctl(cmd, option) -> long

Control the socket with WSAIoctl syscall. Currently supported 'cmd' values are
SIO_RCVALL:  'option' must be one of the socket.RCVALL_* constants.
SIO_KEEPALIVE_VALS:  'option' is a tuple of (onoff, timeout, interval).
SIO_LOOPBACK_FAST_PATH: 'option' is a boolean value, and is disabled by default"#,
        ),
        "socket.listen" => Some(
            r#"listen([backlog])

Enable a server to accept connections.  If backlog is specified, it must be
at least 0 (if it is lower, it is set to 0); it specifies the number of
unaccepted connections that the system will allow before refusing new
connections. If not specified, a default reasonable value is chosen."#,
        ),
        "socket.recv" => Some(
            r#"recv(buffersize[, flags]) -> data

Receive up to buffersize bytes from the socket.  For the optional flags
argument, see the Unix manual.  When no data is available, block until
at least one byte is available or until the remote end is closed.  When
the remote end is closed and all data is read, return the empty string."#,
        ),
        "socket.recv_into" => Some(
            r#"recv_into(buffer, [nbytes[, flags]]) -> nbytes_read

A version of recv() that stores its data into a buffer rather than creating
a new string.  Receive up to buffersize bytes from the socket.  If buffersize
is not specified (or 0), receive up to the size available in the given buffer.

See recv() for documentation about the flags."#,
        ),
        "socket.recvfrom" => Some(
            r#"recvfrom(buffersize[, flags]) -> (data, address info)

Like recv(buffersize, flags) but also return the sender's address info."#,
        ),
        "socket.recvfrom_into" => Some(
            r#"recvfrom_into(buffer[, nbytes[, flags]]) -> (nbytes, address info)

Like recv_into(buffer[, nbytes[, flags]]) but also return the sender's address info."#,
        ),
        "socket.send" => Some(
            r#"send(data[, flags]) -> count

Send a data string to the socket.  For the optional flags
argument, see the Unix manual.  Return the number of bytes
sent; this may be less than len(data) if the network is busy."#,
        ),
        "socket.sendall" => Some(
            r#"sendall(data[, flags])

Send a data string to the socket.  For the optional flags
argument, see the Unix manual.  This calls send() repeatedly
until all data is sent.  If an error occurs, it's impossible
to tell how much data has been sent."#,
        ),
        "socket.sendto" => Some(
            r#"sendto(data[, flags], address) -> count

Like send(data, flags) but allows specifying the destination address.
For IP sockets, the address is a pair (hostaddr, port)."#,
        ),
        "socket.setblocking" => Some(
            r#"setblocking(flag)

Set the socket to blocking (flag is true) or non-blocking (false).
setblocking(True) is equivalent to settimeout(None);
setblocking(False) is equivalent to settimeout(0.0)."#,
        ),
        "socket.setsockopt" => Some(
            r#"setsockopt(level, option, value: int)
setsockopt(level, option, value: buffer)
setsockopt(level, option, None, optlen: int)

Set a socket option.  See the Unix manual for level and option.
The value argument can either be an integer, a string buffer, or
None, optlen."#,
        ),
        "socket.settimeout" => Some(
            r#"settimeout(timeout)

Set a timeout on socket operations.  'timeout' can be a float,
giving in seconds, or None.  Setting a timeout of None disables
the timeout feature and is equivalent to setblocking(1).
Setting a timeout of zero is the same as setblocking(0)."#,
        ),
        "socket.share" => Some(
            r#"share(process_id) -> bytes

Share the socket with another process.  The target process id
must be provided and the resulting bytes object passed to the target
process.  There the shared socket can be instantiated by calling
socket.fromshare()."#,
        ),
        "socket.shutdown" => Some(
            r#"shutdown(flag)

Shut down the reading side of the socket (flag == SHUT_RD), the writing side
of the socket (flag == SHUT_WR), or both ends (flag == SHUT_RDWR)."#,
        ),
        "close" => Some(
            r#"close(integer) -> None

Close an integer socket file descriptor.  This is like os.close(), but for
sockets; on some platforms os.close() won't work for socket file descriptors."#,
        ),
        "dup" => Some(
            r#"dup(integer) -> integer

Duplicate an integer socket file descriptor.  This is like os.dup(), but for
sockets; on some platforms os.dup() won't work for socket file descriptors."#,
        ),
        "getaddrinfo" => Some(
            r#"getaddrinfo(host, port [, family, type, proto, flags])
    -> list of (family, type, proto, canonname, sockaddr)

Resolve host and port into addrinfo struct."#,
        ),
        "getdefaulttimeout" => Some(
            r#"getdefaulttimeout() -> timeout

Returns the default timeout in seconds (float) for new socket objects.
A value of None indicates that new socket objects have no timeout.
When the socket module is first imported, the default is None."#,
        ),
        "gethostbyaddr" => Some(
            r#"gethostbyaddr(host) -> (name, aliaslist, addresslist)

Return the true host name, a list of aliases, and a list of IP addresses,
for a host.  The host argument is a string giving a host name or IP number."#,
        ),
        "gethostbyname" => Some(
            r#"gethostbyname(host) -> address

Return the IP address (a string of the form '255.255.255.255') for a host."#,
        ),
        "gethostbyname_ex" => Some(
            r#"gethostbyname_ex(host) -> (name, aliaslist, addresslist)

Return the true host name, a list of aliases, and a list of IP addresses,
for a host.  The host argument is a string giving a host name or IP number."#,
        ),
        "gethostname" => Some(
            r#"gethostname() -> string

Return the current host name."#,
        ),
        "getnameinfo" => Some(
            r#"getnameinfo(sockaddr, flags) --> (host, port)

Get host and port for a sockaddr."#,
        ),
        "getprotobyname" => Some(
            r#"getprotobyname(name) -> integer

Return the protocol number for the named protocol.  (Rarely used.)"#,
        ),
        "getservbyname" => Some(
            r#"getservbyname(servicename[, protocolname]) -> integer

Return a port number from a service name and protocol name.
The optional protocol name, if given, should be 'tcp' or 'udp',
otherwise any protocol will match."#,
        ),
        "getservbyport" => Some(
            r#"getservbyport(port[, protocolname]) -> string

Return the service name from a port number and protocol name.
The optional protocol name, if given, should be 'tcp' or 'udp',
otherwise any protocol will match."#,
        ),
        "htonl" => Some(
            r#"htonl(integer) -> integer

Convert a 32-bit integer from host to network byte order."#,
        ),
        "htons" => Some(
            r#"htons(integer) -> integer

Convert a 16-bit unsigned integer from host to network byte order."#,
        ),
        "if_indextoname" => Some(
            r#"if_indextoname(if_index)

Returns the interface name corresponding to the interface index if_index."#,
        ),
        "if_nameindex" => Some(
            r#"if_nameindex()

Returns a list of network interface information (index, name) tuples."#,
        ),
        "if_nametoindex" => Some(
            r#"if_nametoindex(if_name)

Returns the interface index corresponding to the interface name if_name."#,
        ),
        "inet_aton" => Some(
            r#"inet_aton(string) -> bytes giving packed 32-bit IP representation

Convert an IP address in string format (123.45.67.89) to the 32-bit packed
binary format used in low-level network functions."#,
        ),
        "inet_ntoa" => Some(
            r#"inet_ntoa(packed_ip) -> ip_address_string

Convert an IP address from 32-bit packed binary format to string format"#,
        ),
        "inet_ntop" => Some(
            r#"inet_ntop(af, packed_ip) -> string formatted IP address

Convert a packed IP address of the given family to string format."#,
        ),
        "inet_pton" => Some(
            r#"inet_pton(af, ip) -> packed IP address string

Convert an IP address from string format to a packed string suitable
for use with low-level network functions."#,
        ),
        "ntohl" => Some(
            r#"ntohl(integer) -> integer

Convert a 32-bit integer from network to host byte order."#,
        ),
        "ntohs" => Some(
            r#"ntohs(integer) -> integer

Convert a 16-bit unsigned integer from network to host byte order."#,
        ),
        "setdefaulttimeout" => Some(
            r#"setdefaulttimeout(timeout)

Set the default timeout in seconds (float) for new socket objects.
A value of None indicates that new socket objects have no timeout.
When the socket module is first imported, the default is None."#,
        ),
        _ => return None,
    })
}
