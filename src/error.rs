//! The errors every command reports the same way.

use serde::Serialize;

/// The kinds scripts and the plugin can match on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Unknown commands, flags or values.
    Usage,
    /// `config.toml` can't be read, or something in it is wrong.
    Config,
    /// `wt` is missing, failed, or answered something moira can't read.
    WtFailed,
    /// The command needs a Project and there is none.
    NotAProject,
    /// Several Projects have the name.
    AmbiguousProject,
    /// `state.json` can't be read or written.
    StateFailed,
    /// Another process kept the state locked.
    StateBusy,
    /// A newer moira wrote `state.json`.
    StateTooNew,
}

/// Serializes to the `{"kind", "message"}` of the JSON contract.
#[derive(Clone, Debug, Serialize)]
pub struct Error {
    pub kind: Kind,
    pub message: String,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self.kind {
            Kind::Usage => 2,
            _ => 1,
        }
    }
}
