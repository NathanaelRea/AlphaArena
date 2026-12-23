//! Controlled tests of recall, credit assignment and sparse rewards. See docs/diagnostics.md.
use aa_sim::schema::{ActionType, EntityType, Field, Schema, Setting};
use aa_sim::{Frame, Game, Outcome, Rng, Settings};

#[derive(Clone, Copy, PartialEq)]
enum Task {
    Recall,
    Delay,
    Chain,
}

#[derive(Clone)]
pub struct Diagnostic {
    task: Task,
    length: usize,
    turn: usize,
    cue: usize,
    correct: usize,
    rng: Rng,
}

impl Diagnostic {
    fn scored(&self) -> bool {
        match self.task {
            Task::Recall => self.turn + 1 == self.length,
            Task::Delay => self.turn == 0,
            Task::Chain => true,
        }
    }

    fn visible_cue(&self) -> usize {
        if self.turn == 0 || self.task == Task::Chain {
            self.cue
        } else {
            2 // blank
        }
    }

    fn action_type(&self, action: usize) -> usize {
        if self.scored() {
            action
        } else if self.task == Task::Recall {
            // A forced acknowledgement leaves a distinct public action in history.
            2 + self.visible_cue()
        } else {
            // Both distractors have identical effects, including on the episode length.
            5 + action
        }
    }
}

impl Game for Diagnostic {
    fn schema() -> serde_json::Value {
        Schema::new("diagnostics", "1.0")
            .all_capabilities()
            .setting(Setting::cat(
                "task",
                &["recall", "delay", "chain"],
                "recall",
            ))
            .setting(Setting::int("length", 1, 64, 6))
            .entity(EntityType::new("trial", 1).fields([
                Field::cat_size("task", 3),
                Field::float("length").scale(64.0),
                Field::float("turn").scale(64.0),
                Field::cat_size("cue", 3).describe("0 left, 1 right, 2 blank"),
                Field::boolean("scored"),
            ]))
            .action(ActionType::new("left"))
            .action(ActionType::new("right"))
            .action(ActionType::new("saw_left"))
            .action(ActionType::new("saw_right"))
            .action(ActionType::new("wait"))
            .action(ActionType::new("distract_a"))
            .action(ActionType::new("distract_b"))
            .max_actions(2)
            .scalars(["correct_fraction", "decisions"])
            .build()
    }

    fn new(seed: u64, settings: &Settings) -> Self {
        let mut rng = Rng::stream(seed, 0);
        Self {
            task: match settings.cat_name("task") {
                "recall" => Task::Recall,
                "delay" => Task::Delay,
                "chain" => Task::Chain,
                _ => unreachable!(),
            },
            length: settings.int("length") as usize,
            turn: 0,
            cue: rng.below(2) as usize,
            correct: 0,
            rng,
        }
    }

    fn n_actions(&self) -> usize {
        if self.is_over() {
            0
        } else if self.task == Task::Recall && !self.scored() {
            1
        } else {
            2
        }
    }

    fn step(&mut self, action: usize) {
        if self.scored() && action == self.cue {
            self.correct += 1;
        }
        self.turn += 1;
        if self.task == Task::Chain && !self.is_over() {
            self.cue = self.rng.below(2) as usize;
        }
    }

    fn is_over(&self) -> bool {
        self.turn == self.length
    }

    fn outcome(&self, out: &mut Outcome) {
        let required = if self.task == Task::Chain {
            self.length
        } else {
            1
        };
        if self.correct == required {
            out.win(0);
        }
        out.set_scalars(
            0,
            &[self.correct as f32 / required as f32, self.turn as f32],
        );
    }

    fn encode(&self, f: &mut Frame) {
        f.entity(
            0,
            0,
            &[
                self.task as usize as f32,
                self.length as f32,
                self.turn as f32,
                self.visible_cue() as f32,
                self.scored() as u8 as f32,
            ],
        );
        for a in 0..self.n_actions() {
            f.action(self.action_type(a), 0, &[], &[]);
        }
    }

    fn reference_action(&self) -> Option<usize> {
        (!self.is_over()).then_some(if self.scored() { self.cue } else { 0 })
    }

    fn describe(&self) -> String {
        if self.is_over() {
            return format!("game over at turn {}", self.turn);
        }
        format!(
            "turn {}/{} cue {}",
            self.turn + 1,
            self.length,
            ["left", "right", "blank"][self.visible_cue()]
        )
    }
}

aa_sim::export_c_abi!(Diagnostic);
