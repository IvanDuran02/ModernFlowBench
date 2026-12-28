//! Static binary for the disposable networkless guest only. No project inputs.
use modernflowbench_environment::{Condition::*, Node, Plan, Role};
use rusqlite::Connection;
use std::{
    env, fs,
    io::{self, Read, Write},
    net::Shutdown,
    os::unix::{
        fs::{DirBuilderExt, chown},
        net::{UnixListener, UnixStream},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

const GUEST: &str = "/bin/stack-lab";
const DATABASE: u8 = 1;
const MIGRATE: u8 = 2;
const API: u8 = 3;
const GRAPH: &[Node] = &[
    Node {
        id: API,
        role: Role::Service,
        timeout_ms: 1500,
        requires: &[(DATABASE, Ready), (MIGRATE, Completed)],
    },
    Node {
        id: MIGRATE,
        role: Role::Job,
        timeout_ms: 1500,
        requires: &[(DATABASE, Ready)],
    },
    Node {
        id: DATABASE,
        role: Role::Service,
        timeout_ms: 1500,
        requires: &[],
    },
];

// One bounded request and reply per connection. No DNS, forwarding or listener
// outside the private directory. read_to_string is capped even for bad input.
fn read(stream: &UnixStream) -> io::Result<String> {
    let mut text = String::new();
    stream.take(513).read_to_string(&mut text)?;
    if text.len() > 512 {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(text)
}

const DB_WAIT: Duration = Duration::from_millis(300);
const CLIENT_WAIT: Duration = Duration::from_millis(900);

fn bounded(stream: &UnixStream, timeout: Duration) -> io::Result<()> {
    let limit = Some(timeout);
    stream.set_read_timeout(limit)?;
    stream.set_write_timeout(limit)
}

fn call(socket: impl AsRef<Path>, request: &str, timeout: Duration) -> io::Result<String> {
    let mut stream = UnixStream::connect(socket)?;
    bounded(&stream, timeout)?;
    stream.write_all(request.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    read(&stream)
}

fn serve(socket: &str, mut handle: impl FnMut(&str) -> String) {
    let listener = UnixListener::bind(socket).unwrap();
    for incoming in listener.incoming() {
        let mut stream = incoming.unwrap();
        bounded(&stream, CLIENT_WAIT).unwrap();
        if let Ok(msg) = read(&stream) {
            let _ = stream.write_all(handle(&msg).as_bytes());
        }
    }
}

fn database() {
    assert!(!Path::new("inventory.db").exists());
    let mut db = Connection::open("inventory.db").unwrap();
    serve("db.sock", |msg| match msg {
        "ping" => db
            .query_row("SELECT 'alive'", [], |row| row.get(0))
            .unwrap(),
        "rollback" | "seed" => {
            let tx = db.transaction().unwrap();
            tx.execute_batch(
                "CREATE TABLE account (id INTEGER PRIMARY KEY, balance INTEGER);
                              INSERT INTO account VALUES(1, 10);",
            )
            .unwrap();
            if msg == "rollback" {
                assert!(tx.execute("INSERT INTO account VALUES(1,20)", []).is_err());
                tx.rollback().unwrap();
                let count: u32 = db
                    .query_row(
                        "SELECT count(*) FROM sqlite_schema WHERE name='account'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(count, 0);
                "rolled-back".into()
            } else {
                tx.commit().unwrap();
                "seeded".into()
            }
        }
        "get" | "add" => {
            if msg == "add" {
                assert_eq!(
                    db.execute("UPDATE account SET balance=balance+1 WHERE id=1", [])
                        .unwrap(),
                    1
                );
            }
            let n: u32 = db
                .query_row("SELECT balance FROM account WHERE id=1", [], |r| r.get(0))
                .unwrap();
            n.to_string()
        }
        _ => "invalid".into(),
    })
}

fn request(token: &str, method: &str) -> String {
    format!("{method} /balance HTTP/1.0\r\nAuthorization: Bearer {token}\r\n\r\n")
}

fn response(body: &str) -> String {
    format!(
        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

const DENIED: &str = "HTTP/1.0 403 Forbidden\r\n\r\n";
const DOWN: &str = "HTTP/1.0 503 Unavailable\r\n\r\n";

fn api() {
    let token = fs::read_to_string("token").unwrap();
    // Deliberately open the endpoint before the application is ready.
    let mut warming = true;
    serve("api.sock", |msg| {
        if std::mem::take(&mut warming) {
            return DOWN.into();
        }
        let op = if msg == request(&token, "GET") {
            "get"
        } else if msg == request(&token, "POST") {
            "add"
        } else {
            return DENIED.into();
        };
        match call("db.sock", op, DB_WAIT) {
            Ok(body) if body.parse::<u32>().is_ok() => response(&body),
            _ => DOWN.into(),
        }
    })
}

struct Stack {
    dir: PathBuf,
    uid: u32,
    token: String,
    database: Option<Child>,
    api: Option<Child>,
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut process) = child.take() {
        process.kill().unwrap();
        process.wait().unwrap();
    }
}

impl Stack {
    fn create(name: &str, uid: u32) -> io::Result<Self> {
        let dir = Path::new("/job").join(name);
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mut bytes = [0; 16];
        fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        let token = format!("{:032x}", u128::from_le_bytes(bytes));
        fs::write(dir.join("token"), &token)?;
        chown(dir.join("token"), Some(uid), Some(uid))?;
        chown(&dir, Some(uid), Some(uid))?;
        Ok(Self {
            dir,
            uid,
            token,
            database: None,
            api: None,
        })
    }

    fn spawn(&self, role: &str) -> Child {
        Command::new(GUEST)
            .arg(role)
            .current_dir(&self.dir)
            .env_clear()
            .stdin(Stdio::null())
            .gid(self.uid)
            .uid(self.uid)
            .spawn()
            .unwrap()
    }

    // Retry socket startup, but require every application reply in order.
    // A successful probe without the deliberate warm-up failure is invalid.
    fn wait_for(&self, socket: &str, msg: &str, expected: &[&str], until: Instant) {
        for &reply in expected {
            loop {
                let remaining = until.saturating_duration_since(Instant::now());
                assert!(!remaining.is_zero(), "service readiness timed out");
                match call(self.dir.join(socket), msg, remaining.min(CLIENT_WAIT)) {
                    Ok(actual) => {
                        assert_eq!(actual, reply);
                        break;
                    }
                    Err(err)
                        if matches!(
                            err.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused
                        ) =>
                    {
                        sleep(Duration::from_millis(10));
                    }
                    Err(_) => panic!("service probe failed"),
                }
            }
        }
    }

    fn start(&mut self, fail_migration: bool) {
        let plan = Plan::compile(GRAPH, API).unwrap();
        let start = Instant::now();
        let mut run = plan.begin(0);
        while let Some(step) = run.next_step() {
            let budget = Duration::from_millis(step.timeout_ms.into());
            let until = Instant::now() + budget;
            let evidence = match step.id {
                DATABASE => {
                    self.database = Some(self.spawn("db"));
                    self.wait_for("db.sock", "ping", &["alive"], until);
                    Some(Ready)
                }
                MIGRATE => {
                    let op = if fail_migration { "rollback" } else { "seed" };
                    let reply = call(self.dir.join("db.sock"), op, budget).unwrap();
                    if fail_migration {
                        assert_eq!(reply, "rolled-back");
                        None
                    } else {
                        assert_eq!(reply, "seeded");
                        Some(Completed)
                    }
                }
                API => {
                    self.api = Some(self.spawn("api"));
                    self.wait_for(
                        "api.sock",
                        &request(&self.token, "GET"),
                        &[DOWN, &response("10")],
                        until,
                    );
                    Some(Ready)
                }
                _ => unreachable!(),
            };
            let observed = run.observe(step.id, evidence, start.elapsed().as_millis() as u64);
            if evidence.is_none() {
                assert_eq!(
                    observed,
                    Err(modernflowbench_environment::Failure::Unhealthy)
                );
                assert!(run.next_step().is_none() && self.api.is_none());
                assert!(!self.dir.join("api.sock").exists());
                return;
            }
            observed.unwrap();
        }
        assert!(run.complete() && !fail_migration);
    }

    fn check(&self, method: &str, expected: &str) {
        assert_eq!(
            call(
                self.dir.join("api.sock"),
                &request(&self.token, method),
                CLIENT_WAIT
            )
            .unwrap(),
            expected
        );
    }

    fn close(mut self) {
        stop(&mut self.api);
        stop(&mut self.database);
        fs::remove_dir_all(&self.dir).unwrap();
        assert!(!self.dir.try_exists().unwrap());
    }
}

fn exercise() {
    let mut a = Stack::create("left", 1001).unwrap();
    let mut b = Stack::create("right", 1002).unwrap();
    a.start(false);
    b.start(false);
    assert!(
        matches!(Stack::create("left",1001), Err(err) if err.kind() == io::ErrorKind::AlreadyExists)
    );
    assert!(UnixListener::bind(a.dir.join("api.sock")).is_err());
    assert!(a.spawn("cross").wait().unwrap().success());
    assert_eq!(
        call(
            b.dir.join("api.sock"),
            &request(&a.token, "POST"),
            CLIENT_WAIT
        )
        .unwrap(),
        DENIED
    );
    a.check("POST", &response("11"));
    b.check("GET", &response("10"));
    stop(&mut a.database);
    a.check("GET", DOWN);
    b.check("POST", &response("11"));
    let old_token = a.token.clone();
    a.close();

    let mut broken = Stack::create("left", 1001).unwrap();
    broken.start(true);
    broken.close();
    b.check("GET", &response("11"));

    let mut fresh = Stack::create("left", 1001).unwrap();
    fresh.start(false);
    assert_eq!(
        call(
            fresh.dir.join("api.sock"),
            &request(&b.token, "GET"),
            CLIENT_WAIT
        )
        .unwrap(),
        DENIED
    );
    assert_eq!(
        call(
            fresh.dir.join("api.sock"),
            &request(&old_token, "POST"),
            CLIENT_WAIT
        )
        .unwrap(),
        DENIED
    );
    fresh.check("GET", &response("10"));
    fresh.close();
    b.check("GET", &response("11"));
    b.close();
}

fn main() {
    assert_eq!(env::current_exe().unwrap(), Path::new(GUEST));
    assert!(
        fs::read_to_string("/proc/cmdline")
            .unwrap()
            .split_whitespace()
            .any(|arg| arg == "mfb_vm=yes")
    );
    match env::args().nth(1).as_deref() {
        Some("db") => database(),
        Some("api") => api(),
        Some("cross") => {
            for path in ["api.sock", "db.sock"] {
                let err = UnixStream::connect(Path::new("/job/right").join(path)).unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
            }
            assert_eq!(
                fs::File::open("/job/right/inventory.db")
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::PermissionDenied
            );
        }
        Some("drive") => exercise(),
        _ => panic!("guest invocation required"),
    }
}
