//! Small files that every sandbox with code of a project has in `/etc`, so that
//! tests can start a server at `localhost`. Only this place has their content.
//! The trial passes it through a shell, all others through Python. Only the
//! sandbox that unpacks archives goes without them. It runs our own helper.

/// Without `host_conf`, glibc gives only the first address. Without `gai_conf`,
/// a server at this name is at ::1, and a client of 127.0.0.1 misses it.
/// These are macros because `concat!` takes no constants.
macro_rules! names {
    (hosts) => {
        "127.0.0.1 localhost\n::1 localhost\n"
    };
    (host_conf) => {
        "multi on\n"
    };
    (gai_conf) => {
        "precedence ::ffff:0:0/96 100\n"
    };
    (python) => {
        concat!(
            "NAMES = {'/etc/hosts': b'''",
            names!(hosts),
            "''', '/etc/host.conf': b'''",
            names!(host_conf),
            "''', '/etc/gai.conf': b'''",
            names!(gai_conf),
            "'''}\n"
        )
    };
}
