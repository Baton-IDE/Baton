//! The helper process with one extension and a test that answers for Baton.

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use baton_ext::protocol::{Call, ToApp, ToHost};
use serde_json::Value;

pub struct Host {
    child: Child,
    stdin: ChildStdin,
    messages: mpsc::Receiver<ToApp>,
}

impl Host {
    /// Starts an extension that runs `body`, an async function's, for the command `run`.
    pub fn start(body: &str) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_baton-ext-host"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("the helper starts");
        let (tx, messages) = mpsc::channel();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = tx.send(serde_json::from_str(&line).expect("a message"));
            }
        });
        let stdin = child.stdin.take().unwrap();
        let mut host = Self { child, stdin, messages };
        let script = format!("baton.commands.on('run', async (arg) => {{\n{body}\n}});");
        host.send(&ToHost::Start { ext: "web".into(), script, folder: None, settings: Default::default() });
        assert_eq!(host.next(), ToApp::Started { ext: "web".into() });
        let call = Call::Command { command: "run".into(), args: Value::Null, values: Default::default(), selections: Default::default(), edit: None };
        host.send(&ToHost::Call { id: 1, ext: "web".into(), call });
        host
    }

    pub fn send(&mut self, message: &ToHost) {
        writeln!(self.stdin, "{}", serde_json::to_string(message).unwrap()).unwrap();
        self.stdin.flush().unwrap();
    }

    pub fn next(&self) -> ToApp {
        self.messages.recv_timeout(Duration::from_secs(20)).expect("a message in time")
    }

    /// The next request: the number to answer it with, its method and its params.
    pub fn request(&self) -> (u64, String, Value) {
        match self.next() {
            ToApp::Request { id, method, params, .. } => (id, method, params),
            other => panic!("expected a request: {other:?}"),
        }
    }

    pub fn answer(&mut self, id: u64, result: Result<Value, &str>) {
        self.send(&ToHost::Reply { id, result: result.map_err(str::to_owned) });
    }

    /// What the command gives in the end; nothing else may come before.
    pub fn result(&self) -> Value {
        match self.next() {
            ToApp::Reply { id: 1, result } => result.expect("the command succeeds"),
            other => panic!("expected the result: {other:?}"),
        }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
