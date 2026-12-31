//! The hand-over with a fake editor and a fake terminal, over the Plan Review's View.

use super::super::*;
use crate::realm::frame_clock::{Gated, InputSource};
use miso_core::protocol::Action;
use miso_core::types::{InterruptCause, Session, apply_certain_decider, apply_decider};
use miso_ui_store::test_support::{ActionReceiver, LiveFixture, ask_plan_review};
use miso_ui_views::{Clock, GlobalEvents, HELD_KEY_DWELL, Id, PlanReviewView, UiMsg};
use ratatui::crossterm::event::Event as TerminalEvent;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex, mpsc};
use tuirealm::application::PollStrategy;
use tuirealm::event::{Event, Key, KeyEvent};
use tuirealm::listener::{Poll, PortResult};
use tuirealm::subscription::{EventClause, Sub, SubClause};
use uuid::Uuid;

const PATH: &str = "/tmp/plans/plan.md";

type Log = Rc<RefCell<Vec<&'static str>>>;

#[derive(Default)]
struct Terminal {
    log: Log,
    fail_suspend: bool,
    fail_resume: bool,
    /// Raises the terminal's interrupts as it is given up and taken back.
    interrupt: bool,
}

impl Terminal {
    /// What Ctrl-C and Ctrl-\ send while the terminal is not raw.
    fn interrupts(&self) {
        if self.interrupt {
            // SAFETY: raising a signal has no precondition.
            unsafe {
                libc::raise(libc::SIGINT);
                libc::raise(libc::SIGQUIT);
            }
        }
    }
}

impl MisoTerminal for Terminal {
    fn draw<F: FnOnce(&mut ratatui::Frame<'_>)>(&mut self, _render: F) -> io::Result<()> {
        unreachable!("nothing is drawn during a hand-over")
    }

    fn draw_with_height<F: FnOnce(&mut ratatui::Frame<'_>)>(
        &mut self,
        _height: u16,
        _render: F,
    ) -> io::Result<()> {
        unreachable!("nothing is drawn during a hand-over")
    }

    fn size(&self) -> io::Result<(u16, u16)> {
        Ok((80, 20))
    }

    fn suspend(&mut self) -> io::Result<()> {
        self.log.borrow_mut().push("suspend");
        self.interrupts();
        match self.fail_suspend {
            true => Err(io::Error::other("no suspend")),
            false => Ok(()),
        }
    }

    fn resume(&mut self) -> io::Result<()> {
        self.log.borrow_mut().push("resume");
        self.interrupts();
        match self.fail_resume {
            true => Err(io::Error::other("no resume")),
            false => Ok(()),
        }
    }

    fn restore(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type Edit = Box<dyn FnMut(&Path, &mut dyn FnMut() -> ControlFlow<()>) -> Result<(), String>>;

struct FakeEditor(Edit);

impl Editor for FakeEditor {
    fn edit(
        &mut self,
        path: &Path,
        waiting: &mut dyn FnMut() -> ControlFlow<()>,
    ) -> Result<(), String> {
        (self.0)(path, waiting)
    }
}

/// Input that counts how often it was read.
#[derive(Clone, Default)]
struct Input(Arc<Mutex<usize>>);

impl InputSource for Input {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn read(&mut self, _wait: Duration) -> io::Result<Option<TerminalEvent>> {
        *self.0.lock().unwrap() += 1;
        Ok(None)
    }
}

/// Whether the gate lets input be read.
fn reads(gate: &InputGate) -> bool {
    let input = Input::default();
    let mut gated = Gated::new(input.clone(), gate.clone());
    gated.read(Duration::ZERO).unwrap();
    *input.0.lock().unwrap() > 0
}

/// A listener holding one Enter, and telling when it has gone to the channel.
struct TypedAhead {
    polls: usize,
    sent: mpsc::Sender<()>,
}

impl Poll<NoUserEvent> for TypedAhead {
    fn poll(&mut self) -> PortResult<Option<Event<NoUserEvent>>> {
        self.polls += 1;
        match self.polls {
            1 => Ok(Some(Event::Keyboard(KeyEvent::from(Key::Enter)))),
            polls => {
                if polls == 2 {
                    // The test may not be listening.
                    let _ = self.sent.send(());
                }
                Ok(None)
            }
        }
    }
}

struct Rig {
    live: Rc<RefCell<LiveFixture>>,
    commands: ActionReceiver,
    agent: Shared<AgentStore>,
    ui: Shared<UiStore>,
    app: RealmApp,
    session: Session,
    gate: InputGate,
    terminal: Terminal,
    now: Arc<Mutex<Instant>>,
}

/// The draft is read again: the same request under a new review id, at `path`.
fn replace(session: &mut Session, path: &str) {
    let mut review = session.plan_review().unwrap().clone();
    review.review_id = Uuid::new_v4();
    review.path = path.into();
    apply_decider(session, |s| s.request_plan_review(review)).unwrap();
}

fn publish(live: &RefCell<LiveFixture>, session: &Session) {
    live.borrow_mut().seat_on(session);
}

impl Rig {
    fn new() -> Self {
        let live = LiveFixture::new();
        let commands = live.receiver();
        let agent = Shared::new(live.store());
        let ui = Shared::<UiStore>::default();
        let now = Arc::new(Mutex::new(Instant::now()));
        let clock: Clock = {
            let now = now.clone();
            Arc::new(move || *now.lock().unwrap())
        };
        let mut app: RealmApp = tuirealm::application::Application::init(Default::default());
        let view = PlanReviewView::new(agent.clone(), ui.clone(), clock, "vi".into());
        app.mount(Id::PlanReview, Box::new(view), Vec::new())
            .unwrap();
        let ticks = vec![Sub::new(EventClause::Tick, SubClause::Always)];
        app.mount(Id::GlobalEvents, Box::new(GlobalEvents), ticks)
            .unwrap();
        app.active(&Id::PlanReview).unwrap();
        let mut session = Session::default();
        ask_plan_review(&mut session, PATH, "# Plan");
        let mut rig = Self {
            live: Rc::new(RefCell::new(live)),
            commands,
            agent,
            ui,
            app,
            session,
            gate: InputGate::default(),
            terminal: Terminal::default(),
            now,
        };
        publish(&rig.live, &rig.session);
        rig.frame();
        rig
    }

    /// The store half of a frame, then the review's draw.
    fn frame(&mut self) -> String {
        {
            let mut store = self.agent.borrow_mut();
            store.drain_inbound();
            store.pin_root();
            store.observe_prompts();
        }
        let backend = ratatui::backend::TestBackend::new(80, 20);
        let mut screen = ratatui::Terminal::new(backend).unwrap();
        screen
            .draw(|f| self.app.view(&Id::PlanReview, f, f.area()))
            .unwrap();
        let buffer = screen.backend().buffer();
        buffer.content.iter().map(|cell| cell.symbol()).collect()
    }

    fn ask_to_edit(&mut self) {
        let key = self.agent.borrow().shown_plan_review().unwrap().0;
        self.ui.borrow_mut().dispatch(UiAction::EditPlan(Some(key)));
    }

    /// Asks to edit and hands over to `edit`.
    fn hand_over(
        &mut self,
        edit: impl FnMut(&Path, &mut dyn FnMut() -> ControlFlow<()>) -> Result<(), String> + 'static,
    ) -> io::Result<()> {
        self.ask_to_edit();
        self.open(edit, None)
    }

    fn open(
        &mut self,
        mut edit: impl FnMut(&Path, &mut dyn FnMut() -> ControlFlow<()>) -> Result<(), String> + 'static,
        quit: Option<&AtomicBool>,
    ) -> io::Result<()> {
        let log = self.terminal.log.clone();
        let edit: Edit = Box::new(move |path, waiting| {
            log.borrow_mut().push("edit");
            edit(path, waiting)
        });
        let log = self.terminal.log.clone();
        let listener = move || {
            log.borrow_mut().push("listen");
            EventListenerCfg::default().tick_interval(Duration::from_millis(1))
        };
        let mut editor = ExternalEditor::new(FakeEditor(edit), self.gate.clone(), listener);
        editor.open_requested(
            &mut self.app,
            Some(&mut self.terminal),
            &self.agent,
            &self.ui,
            quit,
        )
    }

    fn log(&self) -> Vec<&'static str> {
        self.terminal.log.borrow().clone()
    }

    /// The review ids of the Refreshes sent, and nothing else was.
    fn refreshed(&mut self) -> Vec<Uuid> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .map(|action| match action {
                Action::PlanDecision {
                    review_id,
                    decision: PlanDecision::Refresh,
                    ..
                } => review_id,
                other => panic!("expected a Refresh, got {other:?}"),
            })
            .collect()
    }

    fn review_id(&self) -> Uuid {
        self.session.plan_review().unwrap().review_id
    }
}

fn ok(_: &Path, _: &mut dyn FnMut() -> ControlFlow<()>) -> Result<(), String> {
    Ok(())
}

#[test]
fn the_terminal_is_given_up_for_the_editor_and_the_draft_read_again() {
    let mut rig = Rig::new();
    let gate = rig.gate.clone();

    rig.hand_over(move |path, _| {
        assert_eq!(path, Path::new(PATH), "the published review's path");
        assert!(!reads(&gate), "Miso read the editor's input");
        Ok(())
    })
    .unwrap();

    assert_eq!(rig.log(), ["suspend", "edit", "resume", "listen"]);
    assert!(reads(&rig.gate));
    assert_eq!(rig.refreshed(), [rig.review_id()]);
    assert_eq!(rig.ui.borrow().select(|ui| ui.edit_plan), None);
}

#[test]
fn an_interrupt_while_the_terminal_is_given_up_leaves_miso_running() {
    super::in_child("hand_over::interrupted_suspend_child");
}

#[test]
#[ignore = "run by the test above, in its own process"]
fn interrupted_suspend_child() {
    // As under a shell with job control, whatever ran the tests.
    // SAFETY: the default action is valid for both.
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_DFL);
        libc::signal(libc::SIGQUIT, libc::SIG_DFL);
    }
    let mut rig = Rig::new();
    rig.terminal.interrupt = true;

    rig.hand_over(ok).unwrap();

    assert_eq!(rig.log(), ["suspend", "edit", "resume", "listen"]);
    super::assert_default_handlers();
}

#[test]
fn the_request_is_taken_once() {
    let mut rig = Rig::new();
    rig.hand_over(ok).unwrap();

    rig.open(ok, None).unwrap();

    assert_eq!(rig.log().iter().filter(|step| **step == "edit").count(), 1);
}

#[test]
fn a_request_for_a_review_no_longer_shown_does_nothing() {
    let mut rig = Rig::new();
    rig.ask_to_edit();
    replace(&mut rig.session, PATH);
    publish(&rig.live, &rig.session);
    rig.frame();

    rig.open(ok, None).unwrap();

    assert!(rig.log().is_empty());
}

#[test]
fn what_was_typed_before_the_editor_opened_cannot_act_on_the_review() {
    let mut rig = Rig::new();
    let (sent, typed) = mpsc::channel();
    let port = TypedAhead { polls: 0, sent };
    rig.app
        .restart_listener(EventListenerCfg::default().add_port(
            Box::new(port),
            Duration::from_millis(1),
            1,
        ))
        .unwrap();
    typed.recv_timeout(Duration::from_secs(5)).unwrap();

    rig.hand_over(ok).unwrap();
    // The review is on screen and its wait over, as for a key that would count.
    rig.frame();
    *rig.now.lock().unwrap() += HELD_KEY_DWELL;
    let messages = rig
        .app
        .tick(PollStrategy::Once(Duration::from_secs(5)))
        .unwrap();

    assert_eq!(rig.refreshed(), [rig.review_id()]);
    // The new listener still reaches what subscribed to the first.
    assert!(messages.contains(&UiMsg::Tick), "{messages:?}");
}

#[test]
fn updates_are_folded_in_while_the_editor_runs_and_the_replacement_is_refreshed() {
    let mut rig = Rig::new();
    let mut replaced = rig.session.clone();
    replace(&mut replaced, PATH);
    let new_id = replaced.plan_review().unwrap().review_id;
    let live = rig.live.clone();
    let agent = rig.agent.clone();

    rig.hand_over(move |_, waiting| {
        publish(&live, &replaced);
        assert!(waiting().is_continue());
        agent.borrow_mut().pin_root();
        let root = agent.borrow().root().cloned().unwrap();
        assert_eq!(root.plan_review().unwrap().review_id, new_id);
        Ok(())
    })
    .unwrap();

    assert_eq!(rig.refreshed(), [new_id]);
}

#[test]
fn nothing_is_sent_for_a_review_that_is_gone_or_another_plan() {
    let changes: [fn(&mut Session); 2] = [
        // Another terminal settled it.
        |session| {
            apply_certain_decider(session, |s| {
                s.interrupt_assistant_turn(InterruptCause::UserStop)
            });
        },
        |session| replace(session, "/tmp/plans/other.md"),
    ];
    for change in changes {
        for result in [Ok(()), Err("vi exited with code 1".to_owned())] {
            let mut rig = Rig::new();
            let mut changed = rig.session.clone();
            change(&mut changed);
            let live = rig.live.clone();

            rig.hand_over(move |_, _| {
                publish(&live, &changed);
                result.clone()
            })
            .unwrap();

            assert!(rig.refreshed().is_empty());
            assert!(!rig.frame().contains("exited with code"));
        }
    }
}

#[test]
fn a_failed_editor_shows_why_in_the_review_and_refreshes_nothing() {
    let mut rig = Rig::new();

    rig.hand_over(|_, _| Err("vi exited with code 1".into()))
        .unwrap();

    assert!(rig.refreshed().is_empty());
    assert!(rig.frame().contains("vi exited with code 1"));
}

#[test]
fn a_terminal_that_cannot_be_given_up_stays_with_miso_and_says_why() {
    let mut rig = Rig::new();
    rig.terminal.fail_suspend = true;

    rig.hand_over(ok).unwrap();

    assert_eq!(rig.log(), ["suspend"]);
    assert!(reads(&rig.gate));
    assert!(rig.frame().contains("no suspend"));
}

/// A read that does not end until told to.
struct Stuck(mpsc::Receiver<()>, mpsc::Sender<()>);

impl InputSource for Stuck {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn read(&mut self, _wait: Duration) -> io::Result<Option<TerminalEvent>> {
        self.1.send(()).unwrap();
        // Ends when the test drops its end.
        let _ = self.0.recv();
        Ok(None)
    }
}

#[test]
fn input_that_does_not_stop_leaves_everything_as_it_was_and_says_why() {
    let mut rig = Rig::new();
    let (release, released) = mpsc::channel();
    let (entered, reading) = mpsc::channel();
    let mut stuck = Gated::new(Stuck(released, entered), rig.gate.clone());
    let reader = std::thread::spawn(move || stuck.read(Duration::ZERO).map(drop));
    reading.recv().unwrap();

    rig.hand_over(ok).unwrap();

    drop(release);
    reader.join().unwrap().unwrap();
    assert!(rig.log().is_empty());
    assert!(reads(&rig.gate));
    assert!(rig.frame().contains("did not stop"));
}

#[test]
fn a_terminal_that_cannot_be_taken_back_ends_the_run() {
    let mut rig = Rig::new();
    rig.terminal.fail_resume = true;

    let error = rig.hand_over(ok).unwrap_err();

    assert_eq!(error.to_string(), "no resume");
    assert_eq!(rig.log(), ["suspend", "edit", "resume"]);
    assert!(rig.refreshed().is_empty());
}

#[test]
fn a_quit_ends_the_editor_and_takes_the_terminal_back_for_the_run_to_restore() {
    let mut rig = Rig::new();
    rig.terminal.fail_resume = true;
    let quit = Arc::new(AtomicBool::new(false));
    rig.ask_to_edit();
    let signalled = quit.clone();

    rig.open(
        move |_, waiting| {
            assert!(waiting().is_continue());
            signalled.store(true, Ordering::SeqCst);
            assert!(waiting().is_break(), "the editor is not told to end");
            Err("vi was ended".into())
        },
        Some(&quit),
    )
    .unwrap();

    assert_eq!(rig.log(), ["suspend", "edit", "resume"]);
    assert!(rig.refreshed().is_empty());
}

#[test]
fn a_quit_the_wait_never_saw_still_ends_the_run_without_an_error() {
    let mut rig = Rig::new();
    // A closed terminal hangs up the editor too, which can end before the wait reads the flag.
    rig.terminal.fail_resume = true;
    let quit = Arc::new(AtomicBool::new(false));
    rig.ask_to_edit();
    let signalled = quit.clone();

    rig.open(
        move |_, _| {
            signalled.store(true, Ordering::SeqCst);
            Err("vi was ended by signal 1".into())
        },
        Some(&quit),
    )
    .unwrap();

    assert_eq!(rig.log(), ["suspend", "edit", "resume"]);
    assert!(rig.refreshed().is_empty());
}
