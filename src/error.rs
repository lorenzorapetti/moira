//! The errors every command reports the same way.

use serde::Serialize;

use crate::wt::Hook;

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
    /// Opening would run project hooks nobody approved. They are in `hooks`.
    HooksNeedApproval,
    /// Rex isn't running, or can't answer.
    RexUnavailable,
    /// `state.json` can't be read or written.
    StateFailed,
    /// Another process kept the state locked.
    StateBusy,
    /// A newer moira wrote `state.json`.
    StateTooNew,
}

/// Serializes to the `{"kind", "message"}` of the JSON contract, with `hooks`
/// too when they need approval.
#[derive(Clone, Debug, Serialize)]
pub struct Error {
    pub kind: Kind,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<Hook>,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hooks: Vec::new(),
        }
    }

    pub fn hooks_need_approval(hooks: Vec<Hook>) -> Self {
        let message = "this Project has hooks nobody approved: use --approve-hooks to run them \
                       this time, or --no-hooks to skip every hook";
        Self {
            hooks,
            ..Self::new(Kind::HooksNeedApproval, message)
        }
    }

    pub fn exit_code(&self) -> u8 {
        match self.kind {
            Kind::Usage => 2,
            _ => 1,
        }
    }
}
