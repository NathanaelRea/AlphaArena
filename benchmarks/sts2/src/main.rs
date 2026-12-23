use aa_sts2::Sts2;
use serde_json::{Value, json};
use std::io::{self, BufRead};

fn main() {
    if std::env::args().nth(1).as_deref() != Some("--probe") {
        return aa_sim::server::main::<Sts2>("aa-sts2");
    }
    // Keep the verification channel separate from the training pipe.
    let mut game = None;
    for line in io::stdin().lock().lines().map_while(Result::ok) {
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let req: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            match req["op"].as_str() {
                Some("reset") if req["mode"] == "run" => {
                    game = Some(Sts2::run(req["seed"].as_str().ok_or("expected run seed")?)?);
                }
                Some("reset") if req["spec"].is_object() => {
                    game = Some(Sts2::practice(&req["spec"])?)
                }
                Some("step") => {
                    let a = req["action"].as_u64().ok_or("expected action")?;
                    game.as_mut().ok_or("reset first")?.advance(a as usize)?;
                }
                _ => return Err("expected reset or step".into()),
            }
            game.as_ref().unwrap().probe()
        }))
        .unwrap_or_else(|e| Err(aa_sim::sim::panic_message(&*e)));
        println!(
            "{}",
            reply.unwrap_or_else(|error| {
                game = None;
                json!({"ok":false, "error":error})
            })
        );
    }
}
