//! `HTTPServer.server_bind`, `_get_best_family` and `test`
//! (`Lib/http/server.py`).

use crate::builtin_modules::threading::args::{Sig, bind, sig, sig_star};
use crate::error::Result;
use crate::interpreter::{ExpandedCallArg, Interpreter};
use crate::value::Value;

use super::support::{
    attr, builtin, call, call_global, call_global_kw, global, global_path, method, set_attr, slice,
    test_defaults, try_except, unpack, unpack2,
};

const SERVER_BIND: Sig = sig("HTTPServer.server_bind", &["self"], 0);
const GET_BEST_FAMILY: Sig = sig_star("_get_best_family", &[], 0);
const TEST: Sig = sig(
    "test",
    &["HandlerClass", "ServerClass", "protocol", "port", "bind"],
    5,
);

pub(super) fn server_bind(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let this = bind(&SERVER_BIND, args)?.req(0);
    // socketserver.TCPServer.server_bind(self)
    let base_bind = global_path(interp, &["socketserver", "TCPServer", "server_bind"])?;
    call(interp, base_bind, std::slice::from_ref(&this))?;
    let address = attr(interp, &this, "server_address")?;
    let head = slice(interp, &address, None, Some(Value::int(2)))?;
    let (host, port) = unpack2(interp, &head)?;
    let fqdn = call_global(interp, &["socket", "getfqdn"], &[host])?;
    set_attr(interp, &this, "server_name", fqdn)?;
    set_attr(interp, &this, "server_port", port)?;
    Ok(Value::none())
}

pub(super) fn get_best_family(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let address = bind(&GET_BEST_FAMILY, args)?.var_pos;
    let sock_stream = global_path(interp, &["socket", "SOCK_STREAM"])?;
    let ai_passive = global_path(interp, &["socket", "AI_PASSIVE"])?;
    let infos = call_global_kw(
        interp,
        &["socket", "getaddrinfo"],
        &address,
        &[("type", sock_stream), ("flags", ai_passive)],
    )?;
    let iter = builtin(interp, "iter")?;
    let iterator = call(interp, iter, &[infos])?;
    let next = builtin(interp, "next")?;
    let first = call(interp, next, &[iterator])?;
    let mut fields = unpack(interp, &first, 5)?.into_iter();
    let family = fields.next().unwrap_or_else(Value::none);
    let sockaddr = fields.nth(3).unwrap_or_else(Value::none);
    Ok(Value::tuple(vec![family, sockaddr]))
}

pub(super) fn test(interp: &mut Interpreter, args: &[ExpandedCallArg]) -> Result<Value> {
    let mut b = bind(&TEST, args)?;
    let (default_handler, default_server) = test_defaults()?;
    let handler_class = b.or(0, || default_handler);
    let server_class = b.or(1, || default_server);
    let protocol = b.or(2, || Value::string("HTTP/1.0"));
    let port = b.or(3, || Value::int(8000));
    let bind_address = b.or_none(4);

    let best = call_global(interp, &["_get_best_family"], &[bind_address, port])?;
    let (family, addr) = unpack2(interp, &best)?;
    set_attr(interp, &server_class, "address_family", family)?;
    set_attr(interp, &handler_class, "protocol_version", protocol)?;
    let httpd = call(interp, server_class, &[addr, handler_class])?;
    crate::builtin_modules::threading::support::with_cm_as(interp, &httpd, |interp, httpd| {
        let sock = attr(interp, &httpd, "socket")?;
        let name = method(interp, &sock, "getsockname", &[])?;
        let head = slice(interp, &name, None, Some(Value::int(2)))?;
        let (host, port) = unpack2(interp, &head)?;
        let host_text = format_field(interp, &host)?;
        let port_text = format_field(interp, &port)?;
        let url_host = if super::support::contains(interp, &Value::string(":"), &host)? {
            format!("[{host_text}]")
        } else {
            host_text.clone()
        };
        let print = global(interp, "print")?;
        call(
            interp,
            print.clone(),
            &[Value::string(format!(
                "Serving HTTP on {host_text} port {port_text} (http://{url_host}:{port_text}/) ..."
            ))],
        )?;
        try_except(
            interp,
            |interp| method(interp, &httpd, "serve_forever", &[]).map(|_| ()),
            |_, exc| Ok(super::support::exc_is_builtin(exc, "KeyboardInterrupt")),
            |interp, _| {
                call(
                    interp,
                    print,
                    &[Value::string("\nKeyboard interrupt received, exiting.")],
                )?;
                call_global(interp, &["sys", "exit"], &[Value::int(0)])?;
                Ok(())
            },
        )
    })?;
    Ok(Value::none())
}

/// `class DualStackServer(ThreadingHTTPServer).server_bind` of the
/// `python -m http.server` block: suppress the error of turning `IPV6_V6ONLY`
/// off (an IPv4 socket), then `super().server_bind()`.
pub(super) fn dual_stack_server_bind(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let this = bind(&SERVER_BIND, args)?.req(0);
    try_except(
        interp,
        |interp| {
            let sock = attr(interp, &this, "socket")?;
            let level = global_path(interp, &["socket", "IPPROTO_IPV6"])?;
            let option = global_path(interp, &["socket", "IPV6_V6ONLY"])?;
            method(interp, &sock, "setsockopt", &[level, option, Value::int(0)]).map(|_| ())
        },
        |_, exc| Ok(super::support::exc_is_builtin(exc, "Exception")),
        |_, _| Ok(()),
    )?;
    server_bind(interp, args)
}

const FINISH_REQUEST: Sig = sig(
    "DualStackServer.finish_request",
    &["self", "request", "client_address"],
    0,
);

/// `DualStackServer.finish_request`: hand the handler the served directory.
pub(super) fn dual_stack_finish_request(
    interp: &mut Interpreter,
    args: &[ExpandedCallArg],
) -> Result<Value> {
    let mut b = bind(&FINISH_REQUEST, args)?;
    let this = b.req(0);
    let request = b.req(1);
    let client_address = b.req(2);
    let handler_class = attr(interp, &this, "RequestHandlerClass")?;
    let directory = attr(interp, &this, "_directory")?;
    super::support::call_kw(
        interp,
        handler_class,
        &[request, client_address, this],
        &[("directory", directory)],
    )?;
    Ok(Value::none())
}

/// The `if __name__ == '__main__':` block of `Lib/http/server.py`
/// (`python -m http.server [--cgi] [-b ADDRESS] [-d DIRECTORY]
/// [-p VERSION] [port]`).
pub(super) fn main(interp: &mut Interpreter) -> Result<Value> {
    use crate::builtin_modules::cli_support::{Parser, field, flag, text};

    let parser = Parser::new(interp, &[])?;
    parser.add(
        interp,
        &["--cgi"],
        &[
            ("action", text("store_true")),
            ("help", text("run as CGI server")),
        ],
    )?;
    parser.add(
        interp,
        &["-b", "--bind"],
        &[
            ("metavar", text("ADDRESS")),
            (
                "help",
                text("bind to this address (default: all interfaces)"),
            ),
        ],
    )?;
    let cwd = call_global(interp, &["os", "getcwd"], &[])?;
    parser.add(
        interp,
        &["-d", "--directory"],
        &[
            ("default", cwd),
            (
                "help",
                text("serve this directory (default: current directory)"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["-p", "--protocol"],
        &[
            ("metavar", text("VERSION")),
            ("default", text("HTTP/1.0")),
            (
                "help",
                text("conform to this HTTP version (default: %(default)s)"),
            ),
        ],
    )?;
    parser.add(
        interp,
        &["port"],
        &[
            ("default", Value::int(8000)),
            ("type", Value::builtin_function("int")),
            ("nargs", text("?")),
            ("help", text("bind to this port (default: %(default)s)")),
        ],
    )?;
    let args = parser.parse(interp, None)?;
    let handler_class = if flag(interp, &args, "cgi")? {
        global(interp, "CGIHTTPRequestHandler")?
    } else {
        global(interp, "SimpleHTTPRequestHandler")?
    };

    let server_class = super::support::dual_stack_server()?;
    let directory = field(interp, &args, "directory")?;
    set_attr(interp, &server_class, "_directory", directory)?;
    let port = field(interp, &args, "port")?;
    let bind_address = field(interp, &args, "bind")?;
    let protocol = field(interp, &args, "protocol")?;
    let call_args: Vec<ExpandedCallArg> = [
        ("HandlerClass", handler_class),
        ("ServerClass", server_class),
        ("port", port),
        ("bind", bind_address),
        ("protocol", protocol),
    ]
    .into_iter()
    .map(|(name, value)| ExpandedCallArg {
        name: Some(name.to_string()),
        value,
    })
    .collect();
    test(interp, &call_args)?;
    Ok(Value::none())
}

/// An f-string `{value}` field: `format(value, '')`.
fn format_field(interp: &mut Interpreter, value: &Value) -> Result<String> {
    let formatted = match value.kind() {
        crate::value::ValueKind::Str(_) => value.clone(),
        _ => {
            let format = builtin(interp, "format")?;
            call(interp, format, std::slice::from_ref(value))?
        }
    };
    Ok(formatted.as_str().unwrap_or_default().to_string())
}
