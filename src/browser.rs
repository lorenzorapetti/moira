//! Showing a page in the user's browser.

use std::io;
use std::process::Command;

use crate::process;

/// Opens this URL. It can take as long as the browser runs, so call it in a thread of its
/// own. The error is the message for the user.
pub fn open(url: &str) -> Result<(), String> {
    // It comes from a Tracker or a Forge, and `xdg-open` also opens files and programs.
    if !["https://", "http://"]
        .iter()
        .any(|web| url.starts_with(web))
    {
        return Err(format!("{url:?} isn't the address of a web page"));
    }
    let mut command = Command::new("xdg-open");
    command.arg(url);
    let status = process::detach(&mut command).status().map_err(|error| {
        let reason = match error.kind() {
            io::ErrorKind::NotFound => "is xdg-open on PATH?".to_owned(),
            _ => error.to_string(),
        };
        format!("Can't open {url}: {reason}")
    })?;
    if !status.success() {
        return Err(format!("Can't open {url}: xdg-open failed ({status})"));
    }
    Ok(())
}
