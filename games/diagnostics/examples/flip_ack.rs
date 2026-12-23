//! Negative control. Invert only the forced acknowledgement, leaving cues and rewards unchanged.
use aa_diagnostics::Diagnostic;
use aa_sim::{Frame, Game, Outcome, Settings};

#[derive(Clone)]
struct FlipAck(Diagnostic);

impl Game for FlipAck {
    fn schema() -> serde_json::Value {
        Diagnostic::schema()
    }
    fn new(seed: u64, settings: &Settings) -> Self {
        Self(Diagnostic::new(seed, settings))
    }
    fn n_actions(&self) -> usize {
        self.0.n_actions()
    }
    fn step(&mut self, action: usize) {
        self.0.step(action);
    }
    fn is_over(&self) -> bool {
        self.0.is_over()
    }
    fn outcome(&self, out: &mut Outcome) {
        self.0.outcome(out);
    }
    fn reference_action(&self) -> Option<usize> {
        self.0.reference_action()
    }
    fn describe(&self) -> String {
        self.0.describe()
    }
    fn encode(&self, frame: &mut Frame) {
        self.0.encode(frame);
        if frame.n_actions() == 1 && matches!(frame.action_type(0), 2 | 3) {
            let opposite = frame.action_type(0) ^ 1;
            let fields = frame.row(0, 0).to_owned();
            frame.clear();
            frame.entity(0, 0, &fields);
            frame.action(opposite, 0, &[], &[]);
        }
    }
}

fn main() {
    aa_sim::server::main::<FlipAck>("flip_ack");
}
