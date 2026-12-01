//! CPython 3.12.3 docstrings for `urllib.request` (`Lib/urllib/request.py`).

pub(super) const MODULE_DOC: &str = r#"An extensible library for opening URLs using a variety of protocols

The simplest way to use this module is to call the urlopen function,
which accepts a string containing a URL or a Request object (described
below).  It opens the URL and returns the results as file-like
object; the returned object has some extra methods described below.

The OpenerDirector manages a collection of Handler objects that do
all the actual work.  Each Handler implements a particular protocol or
option.  The OpenerDirector is a composite object that invokes the
Handlers needed to open the requested URL.  For example, the
HTTPHandler performs HTTP GET and POST requests and deals with
non-error returns.  The HTTPRedirectHandler automatically deals with
HTTP 301, 302, 303, 307, and 308 redirect errors, and the
HTTPDigestAuthHandler deals with digest authentication.

urlopen(url, data=None) -- Basic usage is the same as original
urllib.  pass the url and optionally data to post to an HTTP URL, and
get a file-like object back.  One difference is that you can also pass
a Request instance instead of URL.  Raises a URLError (subclass of
OSError); for HTTP errors, raises an HTTPError, which can also be
treated as a valid response.

build_opener -- Function that creates a new OpenerDirector instance.
Will install the default handlers.  Accepts one or more Handlers as
arguments, either instances or Handler classes that it will
instantiate.  If one of the argument is a subclass of the default
handler, the argument will be installed instead of the default.

install_opener -- Installs a new opener as the default opener.

objects of interest:

OpenerDirector -- Sets up the User Agent as the Python-urllib client and manages
the Handler classes, while dealing with requests and responses.

Request -- An object that encapsulates the state of a request.  The
state can be as simple as the URL.  It can also include extra HTTP
headers, e.g. a User-Agent.

BaseHandler --

internals:
BaseHandler and parent
_call_chain conventions

Example usage:

import urllib.request

# set up authentication info
authinfo = urllib.request.HTTPBasicAuthHandler()
authinfo.add_password(realm='PDQ Application',
                      uri='https://mahler:8092/site-updates.py',
                      user='klem',
                      passwd='geheim$parole')

proxy_support = urllib.request.ProxyHandler({"http" : "http://ahad-haam:3128"})

# build a new opener that adds authentication and caching FTP handlers
opener = urllib.request.build_opener(proxy_support, authinfo,
                                     urllib.request.CacheFTPHandler)

# install it
urllib.request.install_opener(opener)

f = urllib.request.urlopen('https://www.python.org/')
"#;

pub(super) const HTTP_ERROR_PROCESSOR_DOC: &str = "Process HTTP error responses.";

pub(super) const HTTP_DIGEST_AUTH_HANDLER_DOC: &str = "An authentication protocol defined by RFC 2069\n\n    Digest authentication improves on basic authentication because it\n    does not transmit passwords in the clear.\n    ";

pub(super) const URLOPENER_DOC: &str = "Class to open URLs.\n    This is a class rather than just a subroutine because we may need\n    more than one set of global protocol-specific options.\n    Note -- this is a base class for those who don't want the\n    automatic handling of errors type 302 (relocated) and 401\n    (authorization needed).";

pub(super) const FANCY_URLOPENER_DOC: &str =
    "Derived class with handlers for errors we can handle (perhaps).";

pub(super) const FTPWRAPPER_DOC: &str =
    "Class used by open_ftp() for cache of open FTP connections.";

/// Look up the docstring of a `urllib.request` callable by its registry key.
pub(super) fn callable_doc(registry_key: &str) -> Option<Option<&'static str>> {
    let short = registry_key.strip_prefix("urllib.request.")?;
    let doc = match short {
        "urlopen" => Some(
            "Open the URL url, which can be either a string or a Request object.\n\n\
    *data* must be an object specifying additional data to be sent to\n\
    the server, or None if no such data is needed.  See Request for\n\
    details.\n\n\
    urllib.request module uses HTTP/1.1 and includes a \"Connection:close\"\n\
    header in its HTTP requests.\n\n\
    The optional *timeout* parameter specifies a timeout in seconds for\n\
    blocking operations like the connection attempt (if not specified, the\n\
    global default timeout setting will be used). This only works for HTTP,\n\
    HTTPS and FTP connections.\n\n\
    If *context* is specified, it must be a ssl.SSLContext instance describing\n\
    the various SSL options. See HTTPSConnection for more details.\n\n\
    The optional *cafile* and *capath* parameters specify a set of trusted CA\n\
    certificates for HTTPS requests. cafile should point to a single file\n\
    containing a bundle of CA certificates, whereas capath should point to a\n\
    directory of hashed certificate files. More information can be found in\n\
    ssl.SSLContext.load_verify_locations().\n\n\
    The *cadefault* parameter is ignored.\n\n\n\
    This function always returns an object which can work as a\n\
    context manager and has the properties url, headers, and status.\n\
    See urllib.response.addinfourl for more detail on these properties.\n\n\
    For HTTP and HTTPS URLs, this function returns a http.client.HTTPResponse\n\
    object slightly modified. In addition to the three new methods above, the\n\
    msg attribute contains the same information as the reason attribute ---\n\
    the reason phrase returned by the server --- instead of the response\n\
    headers as it is specified in the documentation for HTTPResponse.\n\n\
    For FTP, file, and data URLs and requests explicitly handled by legacy\n\
    URLopener and FancyURLopener classes, this function returns a\n\
    urllib.response.addinfourl object.\n\n\
    Note that None may be returned if no handler handles the request (though\n\
    the default installed global OpenerDirector uses UnknownHandler to ensure\n\
    this never happens).\n\n\
    In addition, if proxy settings are detected (for example, when a *_proxy\n\
    environment variable like http_proxy is set), ProxyHandler is default\n\
    installed and makes sure the requests are handled through the proxy.\n\n    ",
        ),
        "urlretrieve" => Some(
            "\n    Retrieve a URL into a temporary location on disk.\n\n\
    Requires a URL argument. If a filename is passed, it is used as\n\
    the temporary file location. The reporthook argument should be\n\
    a callable that accepts a block number, a read size, and the\n\
    total file size of the URL target. The data argument should be\n\
    valid URL encoded data.\n\n\
    If a filename is passed and the URL points to a local resource,\n\
    the result is a copy from local file to new file.\n\n\
    Returns a tuple containing the path to the newly created\n\
    data file as well as the resulting HTTPMessage object.\n    ",
        ),
        "urlcleanup" => Some("Clean up temporary files from urlretrieve calls."),
        "request_host" => Some(
            "Return request-host, as defined by RFC 2965.\n\n\
    Variation from RFC: returned value is lowercased, for convenient\n\
    comparison.\n\n    ",
        ),
        "build_opener" => Some(
            "Create an opener object from a list of handlers.\n\n\
    The opener will use several default handlers, including support\n\
    for HTTP, FTP and when applicable HTTPS.\n\n\
    If any of the handlers passed as arguments are subclasses of the\n\
    default handlers, the default handlers will not be used.\n    ",
        ),
        "_parse_proxy" => Some(
            "Return (scheme, user, password, host/port) given a URL or an authority.\n\n\
    If a URL is supplied, it must have an authority (host:port) component.\n\
    According to RFC 3986, having an authority component means the URL must\n\
    have two slashes after the scheme.\n    ",
        ),
        "parse_keqv_list" => Some("Parse list of key=value strings where keys are not duplicated."),
        "parse_http_list" => Some(
            "Parse lists as described by RFC 2068 Section 2.\n\n\
    In particular, parse comma-separated lists where the elements of\n\
    the list may include quoted-strings.  A quoted-string could\n\
    contain a comma.  A non-quoted string could have quotes in the\n\
    middle.  Neither commas nor quotes count if they are escaped.\n\
    Only double-quotes count, not single-quotes.\n    ",
        ),
        "url2pathname" => Some(
            "OS-specific conversion from a relative URL of the 'file' scheme\n\
        to a file system path; not recommended for general use.",
        ),
        "pathname2url" => Some(
            "OS-specific conversion from a file system path to a relative URL\n\
        of the 'file' scheme; not recommended for general use.",
        ),
        "localhost" => Some("Return the IP address of the magic hostname 'localhost'."),
        "thishost" => Some("Return the IP addresses of the current host."),
        "ftperrors" => Some("Return the set of errors raised by the FTP class."),
        "noheaders" => Some("Return an empty email Message object."),
        "getproxies_environment" => Some(
            "Return a dictionary of scheme -> proxy server URL mappings.\n\n\
    Scan the environment for variables named <scheme>_proxy;\n\
    this seems to be the standard convention.  If you need a\n\
    different way, you can pass a proxies dictionary to the\n\
    [Fancy]URLopener constructor.\n    ",
        ),
        "proxy_bypass_environment" => Some(
            "Test if proxies should not be used for a particular host.\n\n\
    Checks the proxy dict for the value of no_proxy, which should\n\
    be a list of comma separated DNS suffixes, or '*' for all hosts.\n\n    ",
        ),
        "_proxy_bypass_macosx_sysconf" => Some(
            "\n    Return True iff this host shouldn't be accessed using a proxy\n\n\
    This function uses the MacOSX framework SystemConfiguration\n\
    to fetch the proxy information.\n\n\
    proxy_settings come from _scproxy._get_proxy_settings or get mocked ie:\n\
    { 'exclude_simple': bool,\n\
      'exceptions': ['foo.bar', '*.bar.com', '127.0.0.1', '10.1', '10.0/16']\n\
    }\n    ",
        ),
        "_proxy_bypass_winreg_override" => Some(
            "Return True if the host should bypass the proxy server.\n\n\
    The proxy override list is obtained from the Windows\n\
    Internet settings proxy override registry value.\n\n\
    An example of a proxy override value is:\n\
    \"www.example.com;*.example.net; 192.168.0.1\"\n    ",
        ),
        "getproxies_registry" => Some(
            "Return a dictionary of scheme -> proxy server URL mappings.\n\n\
        Win32 uses the registry to store proxies.\n\n        ",
        ),
        "getproxies" => {
            #[cfg(windows)]
            {
                Some(
                    "Return a dictionary of scheme -> proxy server URL mappings.\n\n\
        Returns settings gathered from the environment, if specified,\n\
        or the registry.\n\n        ",
                )
            }
            #[cfg(not(windows))]
            {
                Some(
                    "Return a dictionary of scheme -> proxy server URL mappings.\n\n\
    Scan the environment for variables named <scheme>_proxy;\n\
    this seems to be the standard convention.  If you need a\n\
    different way, you can pass a proxies dictionary to the\n\
    [Fancy]URLopener constructor.\n    ",
                )
            }
        }
        "proxy_bypass" => {
            #[cfg(windows)]
            {
                Some(
                    "Return True, if host should be bypassed.\n\n\
        Checks proxy settings gathered from the environment, if specified,\n\
        or the registry.\n\n        ",
                )
            }
            #[cfg(not(windows))]
            {
                Some(
                    "Test if proxies should not be used for a particular host.\n\n\
    Checks the proxy dict for the value of no_proxy, which should\n\
    be a list of comma separated DNS suffixes, or '*' for all hosts.\n\n    ",
                )
            }
        }
        "Request.get_method" => Some("Return a string indicating the HTTP request method."),
        "HTTPRedirectHandler.redirect_request" => Some(
            "Return a Request or None in response to a redirect.\n\n\
        This is called by the http_error_30x methods when a\n\
        redirection response is received.  If a redirection should\n\
        take place, return a new Request to allow http_error_30x to\n\
        perform the redirect.  Otherwise, raise HTTPError if no-one\n\
        else should try to handle this url.  Return None if you can't\n\
        but another Handler might.\n        ",
        ),
        "HTTPPasswordMgr.reduce_uri" => {
            Some("Accept authority or URI and extract only the authority and path.")
        }
        "HTTPPasswordMgr.is_suburi" => Some(
            "Check if test is below base in a URI tree\n\n\
        Both args must be URIs in reduced form.\n        ",
        ),
        "AbstractHTTPHandler.do_open" => Some(
            "Return an HTTPResponse object for the request, using http_class.\n\n\
        http_class must implement the HTTPConnection API from http.client.\n        ",
        ),
        "URLopener.addheader" => Some(
            "Add a header to be used by the HTTP interface only\n\
        e.g. u.addheader('Accept', 'sound/basic')",
        ),
        "URLopener.open" => Some("Use URLopener().open(file) instead of open(file, 'r')."),
        "URLopener.open_unknown" | "URLopener.open_unknown_proxy" => {
            Some("Overridable interface to open unknown URL type.")
        }
        "URLopener.retrieve" => Some(
            "retrieve(url) returns (filename, headers) for a local object\n\
        or (tempfilename, headers) for a remote object.",
        ),
        "URLopener._open_generic_http" => Some(
            "Make an HTTP connection using connection_class.\n\n\
        This is an internal method that should be called from\n\
        open_http() or open_https().\n\n\
        Arguments:\n\
        - connection_factory should take a host name and return an\n\
          HTTPConnection instance.\n\
        - url is the url to retrieval or a host, relative-path pair.\n\
        - data is payload for a POST request or None.\n        ",
        ),
        "URLopener.open_http" => Some("Use HTTP protocol."),
        "URLopener.open_https" => Some("Use HTTPS protocol."),
        "URLopener.http_error" => Some(
            "Handle http errors.\n\n\
        Derived class can override this, or provide specific handlers\n\
        named http_error_DDD where DDD is the 3-digit error code.",
        ),
        "URLopener.http_error_default" => {
            Some("Default error handler: close the connection and raise OSError.")
        }
        "URLopener.open_file" => Some("Use local file or FTP depending on form of URL."),
        "URLopener.open_local_file" => Some("Use local file."),
        "URLopener.open_ftp" => Some("Use FTP protocol."),
        "URLopener.open_data" => Some("Use \"data\" URL."),
        "FancyURLopener.http_error_default" => {
            Some("Default error handling -- don't raise an exception.")
        }
        "FancyURLopener.http_error_302" => Some("Error 302 -- relocated (temporarily)."),
        "FancyURLopener.http_error_301" => Some("Error 301 -- also relocated (permanently)."),
        "FancyURLopener.http_error_303" => {
            Some("Error 303 -- also relocated (essentially identical to 302).")
        }
        "FancyURLopener.http_error_307" => {
            Some("Error 307 -- relocated, but turn POST into error.")
        }
        "FancyURLopener.http_error_308" => {
            Some("Error 308 -- relocated, but turn POST into error.")
        }
        "FancyURLopener.http_error_401" => Some(
            "Error 401 -- authentication required.\n\
        This function supports Basic authentication only.",
        ),
        "FancyURLopener.http_error_407" => Some(
            "Error 407 -- proxy authentication required.\n\
        This function supports Basic authentication only.",
        ),
        "FancyURLopener.prompt_user_passwd" => Some("Override this in a GUI environment!"),
        _ => None,
    };
    Some(doc)
}
