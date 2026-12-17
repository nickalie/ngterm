//! `ngtermctl browser clear|links|open` (`agtermctlKit/MiscCommands.swift` `Browser`): the saved browser store of
//! `--persistent` URL overlays and where a clicked terminal link opens, both app-wide, so neither takes `--window`;
//! `links` prints the effective mode through [`crate::output`]'s `text` branch. `open`, this build's addition, opens a
//! web address for one session, in the browser of the machine that shows it.

use ngterm_core::paths::Env;
use ngterm_core::persist::settings::LinkOpenMode;
use ngterm_proto::command::BrowserCmd;
use ngterm_proto::{Args, Command, Request};

use crate::{BasicOptions, ClientOptions, Failure, RequestCommand, TargetOptions};

/// `ngtermctl browser <subcommand>`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Saved browser storage of --persistent URL overlays, and where clicked links open.",
    subcommand_required = true,
    arg_required_else_help = true
)]
pub struct Browser {
    #[command(subcommand)]
    command: BrowserCommand,
}

/// The subcommands, in upstream's `Browser.configuration.subcommands` order.
#[derive(Debug, clap::Subcommand)]
enum BrowserCommand {
    Clear(Clear),
    Links(Links),
    Open(Open),
}

impl Browser {
    /// The subcommand this invocation runs.
    fn command(&self) -> &dyn RequestCommand {
        match &self.command {
            BrowserCommand::Clear(command) => command,
            BrowserCommand::Links(command) => command,
            BrowserCommand::Open(command) => command,
        }
    }

    /// What the parser cannot check, as a usage error's message.
    pub fn check(&self) -> Result<(), String> {
        self.command().validate()
    }

    /// Runs the command.
    pub fn execute(&self, env: &dyn Env) -> Result<(), Failure> {
        self.command().default_run(env)
    }
}

/// A `browser.*` request: neither takes a target.
fn browser_request(cmd: BrowserCmd, args: Option<Args>) -> Request {
    Request {
        cmd: Command::Browser(cmd),
        target: None,
        args,
    }
}

/// `ngtermctl browser clear`: one store serves every window, so no `--window`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Remove every cookie and all site data the saved browser store holds.",
    long_about = "Refused while a --persistent page is open, one in a just-closed session that can still be restored \
                  included: an open page writes its login back. Removing the local data does not sign you out on the \
                  server."
)]
pub struct Clear {
    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Clear {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn make_request(&self) -> Request {
        browser_request(BrowserCmd::Clear, None)
    }
}

/// `ngtermctl browser links [MODE]`: no mode reads the setting. App-wide, so no `--window`.
#[derive(Debug, clap::Args)]
#[command(
    about = "Set or read where a clicked web link in a terminal opens \
             (browser|overlay|overlay95|overlay75|overlay50).",
    long_about = "overlay opens http and https links in a full session web overlay with JavaScript, navigation \
                  buttons and the saved browser store; overlay95, overlay75 and overlay50 open it at that percent of \
                  the session. With no MODE the current one is printed. A link in a HUD, a link clicked while a HUD \
                  is up or the terminal is zoomed, and a link the overlay cannot show open in the browser."
)]
pub struct Links {
    #[arg(help = "Mode: browser, overlay, overlay95, overlay75 or overlay50. Omit to read the current mode.")]
    mode: Option<String>,

    #[command(flatten)]
    options: BasicOptions,
}

impl RequestCommand for Links {
    fn options(&self) -> &BasicOptions {
        &self.options
    }

    fn validate(&self) -> Result<(), String> {
        match &self.mode {
            Some(mode) if LinkOpenMode::from_raw(mode).is_none() => {
                Err("mode must be browser, overlay, overlay95, overlay75 or overlay50".to_owned())
            }
            _ => Ok(()),
        }
    }

    fn make_request(&self) -> Request {
        let args = self.mode.as_ref().map(|mode| Args {
            mode: Some(mode.clone()),
            ..Args::default()
        });
        browser_request(BrowserCmd::Links, args)
    }
}

/// `ngtermctl browser open URL`: the session's web address for the browser of the machine that shows the session.
#[derive(Debug, clap::Args)]
#[command(
    about = "Open an http or https address in the browser of the machine that shows the session.",
    long_about = "A session shown from another machine (Attach Remote) opens the address in that machine's browser; a \
                  localhost address opens through a forward to this host. Else this machine's browser opens it. \
                  ngterm-headless refuses it unless the viewer that leads the pane, or else the session's presenter, is a desktop. Panes \
                  run it through an xdg-open of ngterm's own where the system has none, and as BROWSER when they \
                  inherit none on a machine with no display, with --target and --pane-id set to their session and \
                  pane."
)]
pub struct Open {
    #[arg(help = "The http or https address.")]
    url: String,

    #[arg(
        long = "pane-id",
        help = "Stable pane token of the pane that opens it (NGTERM_PANE_ID); the session's primary pane without one."
    )]
    pane_id: Option<String>,

    #[command(flatten)]
    target: TargetOptions,

    #[command(flatten)]
    options: ClientOptions,
}

impl RequestCommand for Open {
    fn options(&self) -> &BasicOptions {
        &self.options.basic
    }

    fn make_request(&self) -> Request {
        let args = Args {
            url: Some(self.url.clone()),
            pane_id: self.pane_id.clone(),
            ..Args::default()
        };
        Request {
            cmd: Command::Browser(BrowserCmd::Open),
            target: Some(self.target.target.clone()),
            args: self.options.with_window(Some(args)),
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use serde_json::{Value, json};

    use crate::{Command as Cli, Ngtermctl};

    /// `ngtermctl browser <argv>` parsed and validated: the request a run sends as JSON, or the refusal.
    fn outcome(argv: &[&str]) -> Result<Value, String> {
        let line = ["ngtermctl", "browser"].iter().chain(argv).copied();
        let parsed = Ngtermctl::try_parse_from(line).map_err(|error| error.to_string())?;
        let Cli::Browser(group) = parsed.command else {
            panic!("not a browser command")
        };
        group.check()?;
        Ok(serde_json::to_value(group.command().make_request()).unwrap())
    }

    #[test]
    fn clear_sends_no_args_and_takes_no_window() {
        assert_eq!(outcome(&["clear"]).unwrap(), json!({"cmd": "browser.clear"}));
        assert!(outcome(&["clear", "--window", "w1"]).is_err());
        assert!(outcome(&["clear", "--target", "s1"]).is_err());
    }

    #[test]
    fn links_sends_its_mode_or_none_and_takes_no_window() {
        assert_eq!(outcome(&["links"]).unwrap(), json!({"cmd": "browser.links"}));
        for mode in ["browser", "overlay", "overlay95", "overlay75", "overlay50"] {
            assert_eq!(
                outcome(&["links", mode]).unwrap(),
                json!({"cmd": "browser.links", "args": {"mode": mode}})
            );
        }
        for mode in ["tab", "overlay60"] {
            assert_eq!(
                outcome(&["links", mode]).unwrap_err(),
                "mode must be browser, overlay, overlay95, overlay75 or overlay50"
            );
        }
        assert!(outcome(&["links", "overlay", "--window", "w1"]).is_err());
    }

    #[test]
    fn open_sends_the_address_for_the_target_session() {
        assert_eq!(
            outcome(&["open", "http://localhost:8791/"]).unwrap(),
            json!({"cmd": "browser.open", "target": "active", "args": {"url": "http://localhost:8791/"}})
        );
        assert_eq!(
            outcome(&[
                "open",
                "--target",
                "s1",
                "--window",
                "w1",
                "--pane-id",
                "p1",
                "--",
                "https://example.com/a?b=1"
            ])
            .unwrap(),
            json!({"cmd": "browser.open", "target": "s1", "args": {"url": "https://example.com/a?b=1", "paneID": "p1", "window": "w1"}})
        );
        assert!(outcome(&["open"]).is_err(), "an address is required");
    }
}
