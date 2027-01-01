use aa_sts2::Sts2;
use serde_json::{Value, json};
use std::io::{self, BufRead, Read};

// Probe requests contain at most one practice snapshot. Limit the read before
// deserialization, including when the sender never terminates a line.
const MAX_PROBE_BYTES: u64 = 8 * 1024 * 1024;

fn main() {
    if std::env::args().nth(1).as_deref() != Some("--probe") {
        return aa_sim::server::main::<Sts2>("aa-sts2");
    }
    // Keep the verification channel separate from the training pipe.
    let mut game = None;
    let mut input = io::stdin().lock();
    let mut line = String::new();
    loop {
        line.clear();
        match input
            .by_ref()
            .take(MAX_PROBE_BYTES + 1)
            .read_line(&mut line)
        {
            Ok(0) | Err(_) => break,
            Ok(n) if n as u64 > MAX_PROBE_BYTES => {
                println!("{}", json!({"ok":false, "error":"probe request too large"}));
                break;
            }
            Ok(_) => {}
        }
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let req: Value = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            match req["op"].as_str() {
                Some("reset") if req["mode"] == "run" => {
                    let ascension = req["ascension"].as_u64().unwrap_or(10).min(10) as u8;
                    let seed = req["seed"].as_str().ok_or("expected run seed")?;
                    let character = req["character"].as_str().unwrap_or("IRONCLAD");
                    game = Some(Sts2::run(seed, ascension, character)?);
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
