//! moira with somebody there to answer its questions.

use std::fs::File;
use std::io::{Read, Write};
use std::process::{Child, Stdio};

use rustix::pty::{OpenptFlags, grantpt, ioctl_tiocgptpeer, openpt, unlockpt};

use crate::sandbox::Sandbox;

/// moira in a terminal of its own.
pub struct Terminal {
    child: Child,
    screen: File,
    /// Everything on it so far, with what was typed.
    shown: String,
}

impl Terminal {
    pub fn start(sandbox: &Sandbox, folder: &str, args: &[&str]) -> Self {
        let flags = OpenptFlags::RDWR | OpenptFlags::NOCTTY;
        let screen = openpt(flags).expect("open a terminal");
        grantpt(&screen).unwrap();
        unlockpt(&screen).unwrap();
        let inside = File::from(ioctl_tiocgptpeer(&screen, flags).unwrap());
        let child = sandbox
            .command(env!("CARGO_BIN_EXE_moira"))
            .current_dir(sandbox.dir(folder))
            .args(args)
            .stdin(Stdio::from(inside.try_clone().unwrap()))
            .stdout(Stdio::from(inside.try_clone().unwrap()))
            .stderr(Stdio::from(inside))
            .spawn()
            .expect("run moira");
        Self {
            child,
            screen: screen.into(),
            shown: String::new(),
        }
    }

    /// Reads on. False once moira ended.
    fn read(&mut self) -> bool {
        let mut bytes = [0; 4096];
        // It fails when nobody has the other end any more.
        let length = self.screen.read(&mut bytes).unwrap_or(0);
        let text = String::from_utf8_lossy(&bytes[..length]).replace('\r', "");
        self.shown.push_str(&text);
        length > 0
    }

    /// Waits for this question and types the answer.
    pub fn answer(&mut self, question: &str, answer: &str) {
        self.answer_to(&format!("{question} [y/N] "), answer);
    }

    /// The same for a question that ends with other choices.
    pub fn answer_to(&mut self, prompt: &str, answer: &str) {
        self.wait_for_prompt(prompt);
        self.screen.write_all(answer.as_bytes()).unwrap();
    }

    pub fn wait_for(&mut self, question: &str) {
        self.wait_for_prompt(&format!("{question} [y/N] "));
    }

    fn wait_for_prompt(&mut self, prompt: &str) {
        while !self.shown.ends_with(prompt) {
            assert!(self.read(), "never asked {prompt}: {}", self.shown);
        }
    }

    /// Everything it showed, once it ended well.
    pub fn finish(self) -> String {
        self.finish_with(0)
    }

    pub fn finish_with(mut self, code: i32) -> String {
        while self.read() {}
        let status = self.child.wait().unwrap();
        assert_eq!(status.code(), Some(code), "{}", self.shown);
        self.shown
    }
}
