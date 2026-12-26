//! `ngtermctl phone pair`: the code a phone scans, and the question that adds the phone.

use std::io::{BufReader, Read};
#[cfg(unix)]
use std::os::fd::AsFd as AsTerminal;
#[cfg(windows)]
use std::os::windows::io::AsHandle as AsTerminal;
use std::sync::mpsc;
use std::time::Duration;

use ngterm_core::local_time::{civil, offset_at};
use ngterm_core::phones::code::is_dialable;
use ngterm_core::phones::sshd::{check_config, check_program};
use ngterm_core::phones::{
    Addition, AuthorizedPhones, HostIdentity, Invitation, InviteState, PairingCode, PairingInvite, PendingPhone,
    Redemption, now, redeemer,
};
use qrcodegen::{QrCode, QrCodeEcc};

use super::{local, print};
use crate::Failure;

const ANSWER_LIMIT: usize = 64;
/// The light border a QR code needs, in modules.
const QUIET: i32 = 4;

/// See the module docs.
#[derive(Debug, clap::Args)]
#[command(
    about = "Show a code the ngterm phone app scans to pair, and confirm the phone that scans it.",
    long_about = "The code holds a throwaway login that sshd accepts for five minutes, only to ask for the phone's \
                  own key as one restricted entry in ~/.ssh/authorized_keys; the first phone to do so uses it up. The \
                  phone is added only once you confirm it here, after checking that the phone shows the same six \
                  digits; any other answer, no answer within two minutes, or Ctrl-C declines it. Needs a terminal. \
                  Refused when sshd runs a ForceCommand for this user; a ForceCommand matching only some client \
                  addresses cannot be seen here, so pair only through an sshd without one. A rule for one local \
                  address of this host counts only when --address is that IP address. Only the sshd on the code's port \
                  is checked: any other sshd reading the same keys file must also honor the code's command and refuse \
                  it tunnels. For an ssh server other than the system one, such as Homebrew's \
                  OpenSSH, name it with --sshd and, when it runs with -f, its --sshd-config; pass --port when its \
                  port comes from -p or a ListenAddress. Pairing checks the policy of the config named, so it must \
                  be the one the listener runs, with no -o overriding it. Where only an administrator can read that \
                  config, the refusal says how to save sshd's report of it for --sshd-config; the report holds for one \
                  user, address and port, until that config changes."
)]
pub struct Pair {
    #[arg(
        long,
        help = "Address the phone dials. Default: the Tailscale name, else this host's name."
    )]
    address: Option<String>,

    #[arg(long, help = "ssh port the phone dials. Default: the port sshd reports.")]
    port: Option<i64>,

    #[arg(
        long,
        help = "Absolute path of the sshd serving the code's port. Default: the system sshd."
    )]
    sshd: Option<String>,

    #[arg(
        long,
        help = "Absolute path of the config that sshd runs with, or of sshd's report of it. Default: that sshd's own."
    )]
    sshd_config: Option<String>,

    #[arg(
        long,
        help = "Also print the code as text, for a phone without a camera; it stays in the terminal's scrollback."
    )]
    show_code: bool,
}

/// What a cancelled pairing undoes before the process ends.
type Cleanup = Box<dyn Fn() + Send + Sync>;

/// [`ask`] at the terminal of the pairing.
type Ask<'a> = &'a dyn Fn(&mut dyn FnMut(), Duration) -> std::io::Result<Option<String>>;

/// What a pairing touches.
pub(super) struct Context<'a> {
    pub(super) identity: HostIdentity,
    pub(super) phones: AuthorizedPhones,
    pub(super) redeemer: String,
    pub(super) now: &'a dyn Fn() -> i64,
    pub(super) wait: &'a dyn Fn(),
    /// Installs what Ctrl-C and a hangup run.
    pub(super) interrupted: &'a dyn Fn(Cleanup) -> std::io::Result<()>,
    pub(super) ask: Ask<'a>,
}

impl Pair {
    /// Upstream's `validate()`.
    pub(super) fn validate(&self) -> Result<(), String> {
        if self.port.is_some_and(|port| !(1..=65535).contains(&port)) {
            return Err("--port must be 1 to 65535".to_owned());
        }
        if self.address.as_deref().is_some_and(|address| !is_dialable(address)) {
            return Err("--address must be one IP address or DNS name".to_owned());
        }
        if let Some(sshd) = &self.sshd {
            check_program(sshd).map_err(|problem| format!("--sshd: {problem}"))?;
        }
        if let Some(config) = &self.sshd_config {
            check_config(config).map_err(|problem| format!("--sshd-config: {problem}"))?;
        }
        Ok(())
    }

    pub(super) fn execute(&self, identity: HostIdentity, phones: AuthorizedPhones) -> Result<(), Failure> {
        use std::io::IsTerminal as _;
        let stdin = std::io::stdin();
        if !stdin.is_terminal() {
            return Err(Failure::Local(
                "phone pair asks you to confirm the phone, so it needs a terminal".to_owned(),
            ));
        }
        discard_typed(&stdin).map_err(|error| {
            Failure::Local(format!(
                "phone pair cannot drop what was typed in this terminal ({error}); run it in another one"
            ))
        })?;
        #[cfg(windows)]
        console::draw_escapes();
        let context = Context {
            identity,
            phones,
            redeemer: redeemer()
                .map_err(|error| Failure::Local(format!("cannot tell where ngtermctl is installed: {error}")))?,
            now: &now,
            wait: &|| std::thread::sleep(Duration::from_secs(1)),
            interrupted: &on_interrupt,
            ask: &|question, within| ask(std::io::stdin(), question, within),
        };
        self.pair(&context, &mut |line| print(vec![line]))
    }

    pub(super) fn pair(&self, context: &Context<'_>, output: &mut dyn FnMut(String)) -> Result<(), Failure> {
        let mut identity = context.identity.clone();
        if self.sshd.is_some() || self.sshd_config.is_some() {
            identity = identity.serving(self.sshd.as_deref(), self.sshd_config.as_deref());
        }
        let address = self
            .address
            .clone()
            .or_else(|| identity.addresses().into_iter().next())
            .unwrap_or_else(|| "localhost".to_owned());
        let port = self
            .port
            .and_then(|port| u16::try_from(port).ok())
            .or_else(|| identity.config(Some(&address), None)?.ports.first().copied());
        let invitation = identity.invite(
            &address,
            port,
            &context.phones,
            Redemption {
                redeemer: &context.redeemer,
                confirm: true,
            },
            (context.now)(),
        );
        let (code, invite) = match invitation {
            Invitation::Issued(code, invite) => (code, invite),
            Invitation::Refused(reason) => return Err(Failure::Local(format!("no pairing code: {reason}"))),
        };
        let paired = cancel_on_interrupt(context, &invite)
            .and_then(|()| self.show(&code, &invite, output))
            .and_then(|()| wait_for_phone(&invite, context, output));
        if paired.is_err() {
            cancel(&context.phones, &invite);
        }
        paired
    }

    fn show(&self, code: &PairingCode, invite: &PairingInvite, output: &mut dyn FnMut(String)) -> Result<(), Failure> {
        let url = code.url();
        let drawn =
            terminal_qr(&url).ok_or_else(|| Failure::Local("cannot draw the pairing code as a QR code".to_owned()))?;
        output(drawn.join("\n"));
        if self.show_code {
            output(url);
        }
        output(format!(
            "Scan this with the ngterm app on your phone. It needs an app version after {}.",
            env!("CARGO_PKG_VERSION")
        ));
        output(format!(
            "It connects to {} port {} as {}.",
            code.host, code.port, code.user
        ));
        if self.address.is_none() && !code.host.contains(['.', ':']) {
            output(format!(
                "If the phone cannot find {}, run this again with --address and an IP address of this host.",
                code.host
            ));
        }
        output(format!(
            "The first phone to scan it before {} uses it up and waits for you to confirm it here. Ctrl-C cancels it.",
            clock(invite.expires)
        ));
        Ok(())
    }
}

fn cancel_on_interrupt(context: &Context<'_>, invite: &PairingInvite) -> Result<(), Failure> {
    let (phones, invite) = (context.phones.clone(), invite.clone());
    (context.interrupted)(Box::new(move || cancel(&phones, &invite))).map_err(local)
}

/// Takes back the code and the request it became; says when the code stays valid.
fn cancel(phones: &AuthorizedPhones, invite: &PairingInvite) {
    if let Err(failure) = phones.remove_invite(invite.id) {
        eprintln!(
            "could not remove the pairing code ({failure}), so it stays valid until {}",
            clock(invite.expires)
        );
    }
    let _ = phones.decline(invite.id);
}

fn wait_for_phone(
    invite: &PairingInvite,
    context: &Context<'_>,
    output: &mut dyn FnMut(String),
) -> Result<(), Failure> {
    loop {
        let expired = (context.now)() >= invite.expires;
        if expired {
            context.phones.remove_invite(invite.id).map_err(local)?;
        }
        // read after the removal: a phone that used the code just before its deadline still counts
        match context.phones.invite_state(invite.id).map_err(local)? {
            InviteState::Confirming(pending) => return confirm(&pending, context, output),
            InviteState::Added(phone) => output(format!("added {}", phone.name)),
            InviteState::Pending | InviteState::Gone if expired => {
                return Err(Failure::Local(
                    "the pairing code expired; run ngtermctl phone pair again".to_owned(),
                ));
            }
            InviteState::Gone => output("the code ended without adding a phone".to_owned()),
            InviteState::Pending => {
                (context.wait)();
                continue;
            }
        }
        return Ok(());
    }
}

/// The request does nothing until the answer: a decline, no answer and Ctrl-C all leave the phone out.
fn confirm(pending: &PendingPhone, context: &Context<'_>, output: &mut dyn FnMut(String)) -> Result<(), Failure> {
    let name = &pending.name;
    let (first, last) = pending.digits.split_at(3);
    output(format!(
        "{name} asks to pair. Check that the phone shows {first} {last}."
    ));
    let mut question = || {
        output(format!(
            "Add it? Type y and Return to add it; any other answer declines (until {}):",
            clock(pending.expires)
        ));
    };
    let left = u64::try_from(pending.expires - (context.now)()).unwrap_or(0);
    // after the digits, not before: a stopped terminal takes keys while it holds the digits back
    let answer = (context.ask)(&mut question, Duration::from_secs(left))
        .map_err(|error| Failure::Local(format!("cannot ask to confirm {name}: {error}")))?;
    let agreed = answer
        .as_deref()
        .is_some_and(|answer| ["y", "yes"].contains(&answer.trim().to_lowercase().as_str()));
    if !agreed {
        context.phones.decline(pending.id).map_err(local)?;
        let refusal = if answer.is_some() { "declined" } else { "no answer" };
        output(format!("{refusal}: {name} was not added"));
        return Ok(());
    }
    match context.phones.confirm(pending.id, context.now).map_err(local)? {
        Addition::Added(phone) => output(format!("added {}", phone.name)),
        Addition::AlreadyAdded(phone) => output(format!("{} was already added", phone.name)),
        Addition::AwaitingConfirmation(_) => {}
    }
    Ok(())
}

/// Shows `question` and reads its answer, [`read_answer`]'s, from what is typed at `terminal` after this call starts.
pub(super) fn ask(
    terminal: impl Read + AsTerminal + Send + 'static,
    question: &mut dyn FnMut(),
    within: Duration,
) -> std::io::Result<Option<String>> {
    discard_typed(&terminal)?;
    question();
    Ok(read_answer(terminal, within))
}

/// Drops the input that `terminal` holds and nobody read.
#[cfg(unix)]
fn discard_typed(terminal: &impl AsTerminal) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;
    // SAFETY: the descriptor is borrowed, so it is open for the call.
    if unsafe { libc::tcflush(terminal.as_fd().as_raw_fd(), libc::TCIFLUSH) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// One line of `input` without its line feed: `None` at the end of input, past the limit or once `within` passes, so
/// only a whole typed line can agree.
pub(super) fn read_answer(input: impl Read + Send + 'static, within: Duration) -> Option<String> {
    let (sender, received) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = Vec::new();
        for byte in BufReader::new(input).bytes() {
            match byte {
                Ok(b'\n') => {
                    let _ = sender.send(String::from_utf8_lossy(&line).into_owned());
                    return;
                }
                Ok(byte) if line.len() < ANSWER_LIMIT => line.push(byte),
                Ok(_) | Err(_) => return,
            }
        }
    });
    received.recv_timeout(within).ok()
}

/// `text` as a QR code, two modules in a character, black on white whatever the terminal's theme; `None` when it does
/// not fit one.
pub(super) fn terminal_qr(text: &str) -> Option<Vec<String>> {
    let qr = QrCode::encode_text(text, QrCodeEcc::Medium).ok()?;
    let modules = -QUIET..qr.size() + QUIET;
    let row = |y: i32| -> String {
        modules
            .clone()
            .map(|x| match (qr.get_module(x, y), qr.get_module(x, y + 1)) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            })
            .collect()
    };
    let rows = modules.clone().step_by(2).map(row);
    Some(rows.map(|row| format!("\u{1b}[30;47m{row}\u{1b}[0m")).collect())
}

/// The local wall clock at `seconds`.
fn clock(seconds: i64) -> String {
    let at = civil(seconds + offset_at(seconds));
    format!("{:02}:{:02}", at.hour, at.minute)
}

/// Runs `cleanup` and ends the process at Ctrl-C, a hangup or a stop, so a cancelled code stops working at once.
#[cfg(unix)]
pub(super) fn on_interrupt(cleanup: Cleanup) -> std::io::Result<()> {
    use signal_hook::consts::{SIGHUP, SIGINT, SIGTERM};
    let mut signals = signal_hook::iterator::Signals::new([SIGINT, SIGTERM, SIGHUP])?;
    std::thread::spawn(move || {
        if signals.forever().next().is_some() {
            cleanup();
            std::process::exit(130);
        }
    });
    Ok(())
}

#[cfg(windows)]
use console::discard_typed;
#[cfg(windows)]
pub(super) use console::on_interrupt;

#[cfg(windows)]
mod console {
    use std::os::windows::io::{AsHandle, AsRawHandle as _};
    use std::sync::OnceLock;

    use windows_sys::Win32::Foundation::{FALSE, TRUE};
    use windows_sys::Win32::System::Console::{
        ENABLE_PROCESSED_OUTPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, FlushConsoleInputBuffer, GetConsoleMode,
        GetStdHandle, STD_OUTPUT_HANDLE, SetConsoleCtrlHandler, SetConsoleMode,
    };
    use windows_sys::core::BOOL;

    use super::Cleanup;

    static CLEANUP: OnceLock<Cleanup> = OnceLock::new();

    /// Windows runs it on a thread of its own, for Ctrl-C, Ctrl-Break and a closed console.
    unsafe extern "system" fn interrupted(_event: u32) -> BOOL {
        if let Some(cleanup) = CLEANUP.get() {
            cleanup();
        }
        std::process::exit(130)
    }

    /// See the Unix form.
    pub(in crate::phone) fn on_interrupt(cleanup: Cleanup) -> std::io::Result<()> {
        let _ = CLEANUP.set(cleanup);
        // SAFETY: the handler is a valid function for the process's whole life.
        if unsafe { SetConsoleCtrlHandler(Some(interrupted), TRUE) } == FALSE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// See the Unix form.
    pub(super) fn discard_typed(terminal: &impl AsHandle) -> std::io::Result<()> {
        // SAFETY: the handle is borrowed, so it is open for the call, which fails for one that is no console.
        if unsafe { FlushConsoleInputBuffer(terminal.as_handle().as_raw_handle()) } == FALSE {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Lets a plain console read the QR code's colors, which a new one shows as text.
    pub(super) fn draw_escapes() {
        // SAFETY: the call takes no pointer.
        let output = unsafe { GetStdHandle(STD_OUTPUT_HANDLE) };
        let mut mode = 0;
        // SAFETY: `mode` outlives the call, which fails for a handle that is no console.
        if unsafe { GetConsoleMode(output, &raw mut mode) } != FALSE {
            let mode = mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING;
            // SAFETY: the handle is the console whose mode was just read.
            unsafe { SetConsoleMode(output, mode) };
        }
    }
}
