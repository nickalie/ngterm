//! `question.answer` and `question.presence`, which a phone sends (upstream's `ControlDispatcher+Question.swift`), and
//! this host's rule for a held question (`ControlServer+HeldQuestions.swift`, `ServerActions+HeldQuestions.swift`).
//!
//! A question is held only while a phone is paired and nobody can answer it in its terminal. The sweep checks the rule
//! again, and a question that it no longer allows goes back to its agent.

use std::fmt;
use std::time::{Duration, SystemTime};

use ngterm_host::LiveSessionRecord;
use ngterm_proto::command::QuestionCmd;
use ngterm_proto::{Args, ControlResult, Request};
use uuid::Uuid;

use super::{Outcome, args_of};
use crate::Core;
use crate::catalog::frames::CatalogQuestion;
use crate::error::ControlError;
use crate::held_questions::{AgentAsk, HeldAnswer, HeldQuestions};
use crate::model::{Session, SessionContent, StatusPane};
use crate::pane_env::uuid_string;

/// How often the frontend runs [`Core::sweep_held_questions`] while a question is held.
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(2);
/// How long a read of the live sessions may hold the main loop, in a core with no way back onto it. One that takes
/// longer holds no question.
const LISTING_TIMEOUT: Duration = Duration::from_secs(1);
/// The refusal of a question that its agent must ask in its terminal.
const NOT_PRESENTED: &str = "not presented";
const ENDED: &str = "question ended";

/// The held questions of a host that holds them ([`Core::hold_questions`]).
pub(crate) struct Holding {
    pub(crate) book: HeldQuestions,
    phone_paired: Box<dyn Fn() -> bool>,
    /// A sweep waits for its listing off the main loop.
    sweeping: bool,
}

impl fmt::Debug for Holding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Holding")
            .field("book", &self.book)
            .finish_non_exhaustive()
    }
}

/// Answers a `question.*` command.
pub(crate) fn dispatch(core: &mut Core, cmd: QuestionCmd, request: &Request) -> Outcome {
    let args = args_of(request);
    let name = request.cmd;
    let Some(holding) = core.questions.as_mut() else {
        return Err(ControlError::rejected(format!("{name} is not served by this ngterm")));
    };
    let pane = args
        .pane_id
        .as_deref()
        .and_then(|pane| Uuid::try_parse(pane).ok())
        .ok_or_else(|| ControlError::rejected(format!("{name} requires a pane id")))?;
    match cmd {
        QuestionCmd::Answer => answer(&mut holding.book, pane, args),
        QuestionCmd::Presence => presence(&mut holding.book, pane, args),
    }
}

fn answer(book: &mut HeldQuestions, pane: Uuid, args: &Args) -> Outcome {
    let (Some(id), Some(button)) = (args.question.as_deref(), args.button.as_deref()) else {
        return Err(ControlError::rejected(
            "question.answer requires a question and a button",
        ));
    };
    if book.question(id).is_none_or(|hold| hold.pane != pane) {
        return Err(ControlError::rejected(ENDED));
    }
    match book.answer(id, button, args.text.as_deref(), args.selected.as_deref()) {
        HeldAnswer::Accepted => Ok(ControlResult::default()),
        HeldAnswer::Ended => Err(ControlError::rejected(ENDED)),
        HeldAnswer::Invalid => Err(ControlError::rejected("answer does not fit the question")),
    }
}

fn presence(book: &mut HeldQuestions, pane: Uuid, args: &Args) -> Outcome {
    let viewer = args
        .viewer
        .as_deref()
        .filter(|viewer| !viewer.is_empty())
        .ok_or_else(|| ControlError::rejected("question.presence requires a viewer"))?;
    if args.close == Some(true) {
        book.close(viewer);
    } else if !book.open(viewer, pane) {
        return Err(ControlError::rejected("viewer closed"));
    }
    Ok(ControlResult::default())
}

impl Core {
    /// Holds the questions of agents for the phones from here on, in `book`. `phone_paired` tells whether a paired phone
    /// can log in to this machine. Without this call, each question stays in its terminal.
    pub fn hold_questions(&mut self, book: HeldQuestions, phone_paired: Box<dyn Fn() -> bool>) {
        self.questions = Some(Holding {
            book,
            phone_paired,
            sweeping: false,
        });
    }

    pub(crate) fn held_questions(&self) -> Option<&HeldQuestions> {
        self.questions.as_ref().map(|holding| &holding.book)
    }

    /// Holds `asked` for `pane` of `session`, and returns the token that the next step of the same agent call passes back
    /// (upstream's `openAgentAsk`). A `token` that this run did not issue is from a call it does not know.
    pub(crate) fn hold_agent_ask(
        &mut self,
        asked: AgentAsk,
        window: Uuid,
        session: Uuid,
        pane: Uuid,
        token: Option<&str>,
    ) -> Result<String, ControlError> {
        if let Some(reason) = self.refuses_hold(&asked, window, session, pane, token) {
            tracing::info!(%session, %pane, reason, "a question stays in its terminal");
            return Err(ControlError::rejected(NOT_PRESENTED));
        }
        let holding = self
            .questions
            .as_mut()
            .ok_or_else(|| ControlError::rejected(NOT_PRESENTED))?;
        Ok(holding.book.hold(asked, session, pane, window))
    }

    fn refuses_hold(
        &self,
        asked: &AgentAsk,
        window: Uuid,
        session: Uuid,
        pane: Uuid,
        token: Option<&str>,
    ) -> Option<&'static str> {
        let Some(book) = self.held_questions() else {
            return Some("this host holds none");
        };
        if token.is_some_and(|token| !book.issued(token)) {
            return Some("its token is unknown");
        }
        let found = self.library().store(window).and_then(|store| store.session(session));
        let Some(found) = found.filter(|found| found.content() == SessionContent::Terminal) else {
            return Some("the session has no terminal");
        };
        if found.remote_host().is_some() {
            return Some("the session is on another machine");
        }
        if asked.expired(book.now()) || !CatalogQuestion::fits(asked, pane, found) {
            return Some("it expired or is too large");
        }
        if book.phone_open(pane) || book.holds(pane) {
            return Some("a phone has the pane open, or the pane holds a question");
        }
        self.terminal_answers(found, pane, self.list_attached().as_deref())
    }

    /// Why someone can answer a question in `pane` itself, so that no phone gets it; `None` when a phone does. Each thing
    /// this host does not know counts as such a reason. `listed` is a headless origin's read of its live sessions.
    fn terminal_answers(
        &self,
        session: &Session,
        pane: Uuid,
        listed: Option<&[LiveSessionRecord]>,
    ) -> Option<&'static str> {
        let holding = self.questions.as_ref()?;
        if !(holding.phone_paired)() {
            return Some("no phone is paired");
        }
        if self.remote.hub.viewer_in_use() {
            return Some("a machine that shows a session of this one is in use");
        }
        if self.presenter_only() {
            return (!only_this_host_attached(session, pane, listed)).then_some("a terminal is attached to the pane");
        }
        if self.machine_in_use() != Some(false) {
            return Some("this machine is in use");
        }
        if !self.lists_for_phones(session.id()) {
            return Some("the phone list cannot show the session");
        }
        self.remote
            .hub
            .viewed(session.id(), pane)
            .then_some("a machine shows the pane")
    }

    /// Whether nobody is at this machine, nor at one that shows a session of it (upstream's `macsAway`).
    pub(crate) fn machines_away(&self) -> bool {
        !self.remote.hub.viewer_in_use() && (self.presenter_only() || self.machine_in_use() == Some(false))
    }

    /// Whether a phone is paired and nobody has `pane` in view (upstream's `paneQuiet`). A client of a headless origin
    /// alone does not count: a desktop keeps the live session of each attached row open.
    pub(crate) fn nobody_views(&self, session: &Session, pane: Uuid) -> bool {
        if !self.presenter_only() {
            return self.questions.is_some() && self.terminal_answers(session, pane, None).is_none();
        }
        let paired = self.questions.as_ref().is_some_and(|holding| (holding.phone_paired)());
        paired && !self.remote.hub.viewed(session.id(), pane)
    }

    /// Whether the catalog that a phone subscribes to has the window of `session` (upstream's `servesWindow`).
    fn lists_for_phones(&self, session: Uuid) -> bool {
        self.serves_origin_windows()
            && self
                .library()
                .window_holding_session(session)
                .is_some_and(|window| self.origin_window(Some(&uuid_string(window))).is_ok())
    }

    /// A headless origin's live sessions with their attached clients; `None` on a desktop app, and when the read fails.
    fn list_attached(&self) -> Option<Vec<LiveSessionRecord>> {
        if !self.presenter_only() {
            return None;
        }
        self.live.host()?.list_within(LISTING_TIMEOUT).ok()
    }

    /// When the frontend must run [`Core::sweep_held_questions`] next: at the next deadline of a held question, at most
    /// [`SWEEP_INTERVAL`] from now. `None` while none is held.
    #[must_use]
    pub fn held_question_wake(&self) -> Option<Duration> {
        let book = self.held_questions()?;
        let now = book.now();
        book.held()
            .iter()
            .map(|hold| {
                let left = |deadline: SystemTime| deadline.duration_since(now).unwrap_or_default();
                hold.asked.deadline.map_or(SWEEP_INTERVAL, left).min(SWEEP_INTERVAL)
            })
            .min()
    }

    /// Hands back each held question whose hook went quiet, whose time ran out, or which this host would not hold now:
    /// someone came to a machine, attached the pane or removed the last phone. A headless origin lists its live sessions
    /// off the main loop first, one sweep at a time, and the end of the sweep comes back through the poster. Commit
    /// afterwards.
    pub fn sweep_held_questions(&mut self) {
        let Some(holding) = self.questions.as_mut() else {
            return;
        };
        holding.book.sweep();
        if holding.book.held().is_empty() || holding.sweeping {
            return;
        }
        let poster = self.processes.host.as_ref().map(|host| host.poster.clone());
        let (Some(host), Some(poster), true) = (self.live.host(), poster, self.presenter_only()) else {
            let listed = self.list_attached();
            self.end_refused_questions(listed.as_deref());
            return;
        };
        let wanted = self.live.listings.request(host);
        if let Some(holding) = self.questions.as_mut() {
            holding.sweeping = true;
        }
        self.live.listings.on_landed(wanted, move |_| {
            poster(Box::new(move |core: &mut Core| core.finish_question_sweep(wanted)));
        });
    }

    fn finish_question_sweep(&mut self, wanted: u64) {
        if let Some(holding) = self.questions.as_mut() {
            holding.sweeping = false;
        }
        let listed = self.live.listings.landed(wanted).and_then(Result::ok);
        self.end_refused_questions(listed.as_deref());
    }

    fn end_refused_questions(&mut self, listed: Option<&[LiveSessionRecord]>) {
        let ended: Vec<(String, &'static str)> = self
            .held_questions()
            .map(HeldQuestions::held)
            .unwrap_or_default()
            .iter()
            .filter_map(|hold| {
                let session = self
                    .library()
                    .store_for_session(hold.session)
                    .and_then(|store| store.session(hold.session));
                let reason = session.map_or(Some("its session closed"), |session| {
                    self.terminal_answers(session, hold.pane, listed)
                });
                Some((hold.id().to_owned(), reason?))
            })
            .collect();
        for (id, reason) in ended {
            self.end_held_question(&id, reason);
        }
    }

    pub(crate) fn end_held_question(&mut self, id: &str, reason: &str) -> bool {
        self.questions
            .as_mut()
            .is_some_and(|holding| holding.book.cancel(id, reason))
    }

    /// The commit's part: a pane that ended or whose program was replaced hands its question back, and the viewers learn
    /// which panes hold one.
    pub(crate) fn settle_held_questions(&mut self) {
        let vacated = self.library_mut().take_vacated_panes();
        let Some(mut holding) = self.questions.take() else {
            return;
        };
        let library = self.library();
        holding.book.cancel_where("its pane or its program ended", |hold| {
            let lives = library
                .store_for_session(hold.session)
                .and_then(|store| store.session(hold.session))
                .is_some_and(|session| session.pane_role_for_identity(hold.pane).is_some());
            !lives || vacated.contains(&hold.pane)
        });
        let panes = holding.book.panes();
        self.questions = Some(holding);
        self.publish_held_questions(panes);
    }

    /// Whether pane `token` of `session` holds a question, here or on the row's origin ([`Core::hand_back_question`]).
    #[must_use]
    pub fn pane_holds_question(&self, session: Uuid, token: &str) -> bool {
        Uuid::try_parse(token).is_ok_and(|pane| {
            self.held_questions().is_some_and(|book| book.holds(pane)) || self.origin_holds_question(session, pane)
        })
    }

    /// The first key in pane `token` of `session`: hands the question that the pane holds back to its agent, here or on the
    /// row's origin. True when it held one: then the key must not reach the agent. Commit afterwards.
    pub fn hand_back_question(&mut self, session: Uuid, token: &str) -> bool {
        let Ok(pane) = Uuid::try_parse(token) else {
            return false;
        };
        self.hand_back_held_here(pane, "a key in its pane") || self.hand_back_to_origin(session, pane)
    }

    /// Hands back the question that this host holds for `pane`; false when it holds none.
    pub(crate) fn hand_back_held_here(&mut self, pane: Uuid, reason: &str) -> bool {
        let Some(holding) = self.questions.as_mut().filter(|holding| holding.book.holds(pane)) else {
            return false;
        };
        holding.book.hand_back(pane, reason);
        true
    }
}

/// Whether `pane`'s live session has no client but the terminal that `ngterm-headless` itself keeps on each pane.
/// Upstream's server attaches none, so there the count is zero.
fn only_this_host_attached(session: &Session, pane: Uuid, listed: Option<&[LiveSessionRecord]>) -> bool {
    let role = if session.pane_identity == pane {
        StatusPane::Left
    } else {
        StatusPane::Right
    };
    let own = session
        .pane_slot(role)
        .get()
        .is_some_and(|surface| surface.is_realized() && surface.is_live_session());
    let name = crate::live::daemon_name(pane);
    listed
        .into_iter()
        .flatten()
        .find(|record| record.name == name)
        .is_some_and(|record| record.clients == Some(u32::from(own)))
}
