use elnath_sim::{
    Actor, Effect, FORD_ADVICE_PHASE, Game, Inspection, Intent, Journal, Place, Repair,
    WadeForecast,
};
use std::{
    env,
    io::{self, Write},
    path::Path,
};

fn board(game: &Game, actor: Actor) {
    let v = game.valley();
    let p = v.player(actor);
    let partner = v.player(actor.other());
    println!(
        "\n{actor:?} at {:?}   |   tick {}   |   {:?} at {:?}",
        p.place,
        v.tick,
        actor.other(),
        partner.place
    );
    let clock = v.clock();
    println!(
        "Day {}   {:?}   {:?}",
        clock.day + 1,
        clock.time,
        clock.weather
    );
    println!("Local offset (mm)   {:?}", p.offset.0);
    match v.repair {
        Repair::Seeking => println!("Bridge CLOSED  [0/2]   Depot crate unclaimed"),
        Repair::Carrying { carrier, .. } => {
            println!(
                "Bridge CLOSED  [0/2]   {carrier:?} carries the crate (claim {})",
                v.claim()
            );
            if carrier == actor {
                println!("Type release to see how to give up this claim.");
            }
        }
        Repair::Open(r) => {
            println!(
                "Bridge OPEN  [2/2]   Delivered by {:?} at tick {}",
                r.carrier, r.tick
            );
            if let Some(m) = r.maker {
                println!("Seal made by {m:?}");
            }
            println!("Far-bank inspection   {:?}", p.inspection);
        }
    }
    if p.ingredients {
        println!("Pack   1 clay + 1 fiber");
    }
    if let Some(m) = p.seal {
        println!("Pack   survey seal made by {m:?}");
    }
    if let Some(t) = partner.offer_until {
        println!("Seal offered until tick {t}. Type take or cancel.");
    }
    if let Some(ford) = game.ford_preview(actor) {
        print!(
            "Ford   Leave now to reach the bank at phase {}/{} ({}). ",
            ford.bank_phase,
            game.period_ticks(),
            ford.tide.label()
        );
        match ford.wade {
            WadeForecast::Finishes => println!(
                "Wading then finishes with {} ticks to spare{}. Depot in {} ticks.",
                ford.margin_ticks,
                if ford.within_advice() {
                    ""
                } else {
                    ", later than the apprentice advises"
                },
                ford.route_ticks
            ),
            WadeForecast::SweptBack => println!(
                "Wading then gets swept back. wait {} first to arrive at the ebb.",
                ford.wait_ticks
            ),
            WadeForecast::Refused => println!(
                "The surge blocks wading then. wait {} first to arrive at the ebb.",
                ford.wait_ticks
            ),
        }
    }
    let hint = match p.place {
        Place::Bank => {
            println!(
                "Ford   {} at phase {}/450. Surge starts at 360. Crossing needs 180 ticks.",
                game.tide(),
                game.phase()
            );
            if v.repair == Repair::Seeking {
                "ebb to wait for phase 0, wade to try now, home to turn back"
            } else {
                "home to turn back"
            }
        }
        Place::Depot if v.repair == Repair::Seeking && p.has_active_depot_trip() => {
            "pickup to claim the crate, or home to leave it"
        }
        Place::Depot if v.repair == Repair::Seeking => {
            "home to start a new trip, or switch to the other player"
        }
        Place::Depot if v.carrier() == Some(actor.other()) => {
            "switch to the carrier while you wait here, or home via the ridge"
        }
        Place::Depot => "home via the ridge",
        Place::FarSign => match p.inspection {
            Inspection::Available => "inspect to accept the far-bank commission",
            Inspection::Accepted => "check the stonework under the far end",
            _ => "cross back to town",
        },
        Place::Town => match v.repair {
            Repair::Open(_) => match p.inspection {
                Inspection::Checked => "file your inspection at the board",
                Inspection::Filed => {
                    "Inspection filed. Road restored! Try switch to visit as the other player."
                }
                _ => "cross the bridge to reach the inspection sign",
            },
            Repair::Carrying { carrier, .. } if carrier == actor => {
                "deliver the crate to the potter"
            }
            Repair::Carrying { .. } => "switch to the carrier to finish the repair",
            Repair::Seeking if !p.enrolled => "join the repair commission",
            Repair::Seeking if p.offer_until.is_some() => {
                "switch to the recipient to take the seal, or cancel"
            }
            Repair::Seeking if p.seal.is_some() => {
                "ford (90s + tide) or ridge (180s, free). Both return by ridge. Offer a seal with offer."
            }
            Repair::Seeking if p.ingredients => {
                "craft with 1 clay + 1 fiber for the ford, or ridge for free"
            }
            Repair::Seeking if p.claimed => "ridge for free, or take an offered seal",
            Repair::Seeking => "ridge (180s, free) or cache then craft for the ford (90s + tide)",
        },
    };
    println!("Next   {hint}");
}

fn parse(s: &str, game: &Game) -> Option<Intent> {
    use Intent::*;
    if let Some(args) = s.strip_prefix("move ") {
        let mut values = args.split_whitespace();
        let delta = [
            values.next()?.parse().ok()?,
            values.next()?.parse().ok()?,
            values.next()?.parse().ok()?,
        ];
        return values.next().is_none().then_some(Move(delta));
    }
    if let Some(id) = s.strip_prefix("release ") {
        return Some(Release(id.parse().ok()?));
    }
    Some(match s {
        "join" => Join,
        "cache" => Cache,
        "craft" => Craft,
        "offer" => Offer,
        "take" => Take,
        "cancel" => Cancel,
        "ridge" => Ridge,
        "ford" => Ford,
        "wade" => Wade,
        "pickup" => game.valley().pickup_intent(),
        "home" => Home,
        "deliver" => game.valley().delivery_intent(),
        "cross" => Cross,
        "inspect" => Inspect,
        "check" => Check,
        "file" => File,
        _ => Wait(s.strip_prefix("wait ")?.parse().ok()?),
    })
}

fn main() -> io::Result<()> {
    let path = env::args_os()
        .nth(1)
        .unwrap_or_else(|| "valley.save".into());
    let mut session = Journal::open(Path::new(&path))?;
    let mut actor = Actor::A;
    println!(
        "ELNATH  /  The flooded road\nThe flood took the footbridge. The potter needs a crate from the depot."
    );
    println!("Type a command and press Enter. help lists commands. Each turn saves automatically.");
    loop {
        let game = session.game();
        board(game, actor);
        print!("> ");
        io::stdout().flush()?;
        let mut input = String::new();
        if io::stdin().read_line(&mut input)? == 0 {
            break;
        }
        let action = match input.trim() {
            "quit" | "exit" => break,
            "help" => {
                println!(
                    "board  potter  apprentice  switch  quit  move X Y Z (mm)\njoin  cache  craft  offer  take  cancel\nridge  ford  ebb  wait 1..450  wade  pickup  release  home\ndeliver  cross  inspect  check  file"
                );
                continue;
            }
            "board" | "" => continue,
            "switch" => {
                actor = actor.other();
                continue;
            }
            "potter" | "apprentice" => {
                if game.valley().player(actor).place != Place::Town {
                    println!("Return to town to talk.");
                } else if input.trim() == "potter" {
                    let v = game.valley();
                    println!("Potter   {}", v.memory(actor));
                    println!("The potter is {}.", v.potter_routine.goal.activity());
                } else {
                    println!(
                        "Apprentice   Watch the posts. Start by phase {FORD_ADVICE_PHASE} to leave room. The ridge stays dry."
                    );
                }
                continue;
            }
            "ebb" => Intent::Wait(game.until_ebb()),
            "release" => {
                let v = game.valley();
                if v.carrier() == Some(actor) {
                    println!(
                        "Give up this trip and send the crate back to the depot? A spent seal stays spent."
                    );
                    println!("Type release {} to confirm or keep playing.", v.claim());
                } else {
                    println!("Only the current carrier can release the crate.");
                }
                continue;
            }
            s => match parse(s, game) {
                Some(i) => i,
                None => {
                    println!("Unknown command. Type help.");
                    continue;
                }
            },
        };
        match session.play(actor, action)? {
            Ok(Effect::SweptBack) => {
                println!("The river sweeps you back to the bank. Your seal is intact.")
            }
            Ok(Effect::Released) => println!("Crate returned to the depot. Your trip has ended."),
            Ok(Effect::Repaired(_)) => {
                println!("Potter   {}", session.game().valley().memory(actor))
            }
            Ok(Effect::Filed) => println!("The town can use the crossing again."),
            Ok(Effect::Progress) => (),
            Err(reason) => println!("{reason}"),
        }
    }
    println!("Replay digest   {}", session.digest());
    Ok(())
}
