use aa_hextrade::{
    Hextrade, bot,
    game::{Act, N_RES, Phase, START_HAND},
};

pub const DOUBLE_SILK: u8 = 9;

pub fn simulate(seed: u64, planted: bool, mut policy: impl FnMut(usize) -> Option<u8>) -> f64 {
    let mut game = Hextrade::new(seed, 4);
    let focal = (seed % 4) as usize;
    while !game.is_over() {
        let seat = game.to_play;
        let forced = if game.phase == Phase::Provisions && seat == focal {
            // The policy sees only the least productive resource of its own posts.
            let income = game.income(focal);
            let context = (0..N_RES)
                .min_by(|&a, &b| income[a].total_cmp(&income[b]))
                .unwrap();
            policy(context)
        } else {
            None
        };
        let action = match forced {
            Some(id) => game
                .acts
                .iter()
                .position(|&a| a == Act::Provisions(id))
                .unwrap(),
            None => bot::choose(&game),
        };
        // Two extra copies of the starting hand on the double-silk choice, for ANY player.
        // Grant it before apply, so the simulator generates the next legal menu normally.
        if planted && game.acts[action] == Act::Provisions(DOUBLE_SILK) {
            for (count, extra) in game.seats[seat].hand.iter_mut().zip(START_HAND) {
                *count += 2 * extra;
            }
        }
        game.apply(action);
    }
    if game.winners.contains(&focal) {
        1.0 / game.winners.len() as f64
    } else {
        0.0
    }
}

pub fn mean(xs: &[f64]) -> f64 {
    xs.iter().sum::<f64>() / xs.len() as f64
}

// Two predeclared lower bounds, each with error probability 0.025.
// Each paired difference lies in [-1,1], each difference of differences in [-2,2].
pub fn lower(xs: &[f64], width: f64) -> f64 {
    mean(xs) - width * (40_f64.ln() / (2.0 * xs.len() as f64)).sqrt()
}
