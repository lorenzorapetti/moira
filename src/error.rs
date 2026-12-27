//! The errors every command reports the same way.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::wt::Hook;

/// The kinds scripts and the plugin can match on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Unknown commands, flags or values.
    Usage,
    /// The caller, such as the Rex plugin, speaks another protocol.
    ProtocolMismatch,
    /// `config.toml` can't be read, or something in it is wrong.
    Config,
    /// `wt` is missing, failed, or answered something moira can't read.
    WtFailed,
    /// The command needs a Project and there is none.
    NotAProject,
    /// Several Projects have the name.
    AmbiguousProject,
    /// Several Worktrees or linked branches are for the Issue.
    AmbiguousWorktree,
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
    /// `moira background` can't start the program or write its answer.
    BackgroundFailed,
    /// The daemon can't use the file that keeps it the only one.
    LockFailed,
    /// A Tracker or Forge got no token, rejected it, or doesn't let it do this.
    Auth,
    /// The Tracker or Forge doesn't have it, or doesn't show it to this token.
    NotFound,
    /// It changed since moira read it.
    Conflict,
    /// The Tracker or Forge wants fewer requests.
    RateLimited,
    /// The Tracker or Forge can't be reached, or answered nonsense.
    Unavailable,
}

/// Serializes to the `{"kind", "message"}` of the JSON contract, with `hooks`
/// too when they need approval, and moira's `protocol` when the caller speaks another.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Error {
    pub kind: Kind,
    pub message: String,
    #[serde(skip_deserializing, skip_serializing_if = "Vec::is_empty")]
    pub hooks: Vec<Hook>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol: Option<u32>,
    /// How long the service wants moira to wait, if it wants fewer requests.
    #[serde(skip)]
    pub retry_after: Option<Duration>,
    /// The token is fine otherwise, so it is worth asking for something else.
    #[serde(skip)]
    pub only_here: bool,
}

impl Error {
    pub fn new(kind: Kind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            hooks: Vec::new(),
            protocol: None,
            retry_after: None,
            only_here: false,
        }
    }

    /// The service doesn't have this, or doesn't show it.
    pub fn not_found(service: &str, what: &str) -> Self {
        let message = format!("{service} has no {what}, or the token has no access to it");
        Self::new(Kind::NotFound, message)
    }

    pub fn protocol_mismatch(caller: u32, own: u32) -> Self {
        let message =
            format!("the caller speaks protocol {caller}, but this moira speaks protocol {own}");
        Self {
            protocol: Some(own),
            ..Self::new(Kind::ProtocolMismatch, message)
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

    /// Several failures as one, of the first one's kind. None without any.
    pub fn join(errors: impl IntoIterator<Item = Self>) -> Option<Self> {
        let mut errors = errors.into_iter();
        let mut first = errors.next()?;
        let mut messages = vec![first.message.clone()];
        for error in errors {
            // Projects of one source often fail for the same reason.
            if !messages.contains(&error.message) {
                messages.push(error.message);
            }
        }
        first.message = messages.join("; ");
        Some(first)
    }

    /// Whether the account can't ask for anything else now either.
    pub fn is_of_account(&self) -> bool {
        matches!(self.kind, Kind::Auth | Kind::RateLimited) && !self.only_here
    }

    /// Whether the Tracker or Forge itself failed, and not only what moira
    /// asked it for.
    pub fn is_of_source(&self) -> bool {
        self.is_of_account() || self.kind == Kind::Unavailable
    }

    /// The daemon has one more, for `StateTooNew`.
    pub fn exit_code(&self) -> u8 {
        match self.kind {
            Kind::Usage => 2,
            Kind::ProtocolMismatch => 6,
            _ => 1,
        }
    }
}
