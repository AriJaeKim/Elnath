use elnath_sim::{
    Actor::{self, *},
    Command, Effect, Game, Inspection,
    Intent::{self, *},
    Journal, Outcome, Place, Receipt, Repair,
};
use std::{fs, path::PathBuf};

#[derive(Default)]
struct Run {
    id: u64,
}
impl Run {
    fn act(&mut self, g: &mut Game, a: Actor, action: Intent) -> Outcome {
        self.id += 1;
        g.submit(Command {
            actor: a,
            id: self.id,
            action,
        })
    }
    fn play(&mut self, g: &mut Game, a: Actor, actions: &[Intent]) {
        for &action in actions {
            self.act(g, a, action).unwrap();
        }
    }
}

#[test]
fn ridge_repair_then_personal_inspection() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    for intent in [Cross, Pickup, Deliver, Inspect, Check, File, Ridge, Ford] {
        assert!(r.act(&mut g, A, intent).is_err());
    }
    r.play(&mut g, A, &[Join, Ridge, Pickup]);
    assert!(r.act(&mut g, A, Deliver).is_err());
    r.play(&mut g, A, &[Home, Deliver]);
    let receipt = Receipt {
        carrier: A,
        maker: None,
        tick: 10800,
    };
    assert_eq!(g.valley().repair, Repair::Open(receipt));
    assert!(r.act(&mut g, B, Inspect).is_err());
    r.play(&mut g, B, &[Cross, Inspect, Check]);
    assert!(r.act(&mut g, B, File).is_err());
    r.play(&mut g, B, &[Cross, File]);
    assert_eq!(g.valley().player(B).inspection, Inspection::Filed);
    assert_eq!(g.valley().player(A).inspection, Inspection::Unseen);
    assert!(r.act(&mut g, B, File).is_err());
    assert_eq!(r.act(&mut g, B, Deliver), Ok(Effect::Repaired(receipt)));
    assert_eq!(g.valley().tick, 11400);
}

#[test]
fn seal_handoff_and_ford_credit_both_characters() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, A, &[Join, Cache, Craft]);
    assert!(r.act(&mut g, A, Cache).is_err());
    assert!(r.act(&mut g, A, Offer).is_err());
    r.play(&mut g, B, &[Join]);
    r.play(&mut g, A, &[Offer]);
    assert!(r.act(&mut g, A, Ford).is_err());
    r.play(&mut g, B, &[Take]);
    assert_eq!(g.valley().player(A).seal, None);
    assert_eq!(g.valley().player(B).seal, Some(A));
    r.play(&mut g, B, &[Ford]);
    assert_eq!(g.phase(), 360);
    assert!(r.act(&mut g, B, Wade).is_err());
    r.play(&mut g, B, &[Wait(270), Wade, Pickup, Home, Deliver]);
    assert_eq!(
        g.valley().repair,
        Repair::Open(Receipt {
            carrier: B,
            maker: Some(A),
            tick: 8370
        })
    );
    assert!(g.valley().memory(A).contains("stamp"));
    assert!(g.valley().memory(B).contains("crate"));
}

#[test]
fn entry_at_181_fails_then_ridge_earns_no_maker_credit() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, A, &[Join, Cache, Craft, Ford, Wait(271)]);
    assert_eq!(g.phase(), 181);
    assert_eq!(r.act(&mut g, A, Wade), Ok(Effect::SweptBack));
    assert_eq!(g.valley().player(A).place, Place::Bank);
    assert_eq!(g.valley().player(A).seal, Some(A));
    r.play(&mut g, A, &[Home, Ridge, Pickup, Home, Deliver]);
    assert!(matches!(
        g.valley().repair,
        Repair::Open(Receipt { maker: None, .. })
    ));
}

#[test]
fn simultaneous_claims_have_one_winner_and_only_their_trip_counts() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, A, &[Join, Cache, Craft, Ford, Wait(90), Wade]);
    r.play(&mut g, B, &[Join, Ridge, Pickup]);
    assert!(r.act(&mut g, A, Pickup).is_err());
    r.play(&mut g, A, &[Home]);
    assert!(r.act(&mut g, A, Deliver).is_err());
    r.play(&mut g, B, &[Home, Deliver]);
    assert!(matches!(
        g.valley().repair,
        Repair::Open(Receipt {
            carrier: B,
            maker: None,
            ..
        })
    ));
}

#[test]
fn offer_expires_on_tick_900() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, B, &[Join]);
    r.play(
        &mut g,
        A,
        &[Join, Cache, Craft, Offer, Wait(450), Wait(449)],
    );
    assert_eq!(g.valley().player(A).offer_until, Some(900));
    r.play(&mut g, A, &[Wait(1)]);
    assert!(r.act(&mut g, B, Take).is_err());
    assert_eq!(g.valley().player(A).seal, Some(A));
}

#[test]
fn duplicates_are_actor_scoped_and_rejections_stay_rejected() {
    let mut g = Game::new().unwrap();
    let c = Command {
        actor: A,
        id: 1,
        action: Ridge,
    };
    let no = g.submit(c);
    assert!(no.is_err());
    g.submit(Command {
        actor: B,
        action: Join,
        ..c
    })
    .unwrap();
    g.submit(Command {
        id: 2,
        action: Join,
        ..c
    })
    .unwrap();
    assert_eq!(g.submit(c), no);
    let trip = Command { id: 3, ..c };
    assert_eq!(g.submit(trip), g.submit(trip));
    assert_eq!(g.valley().tick, 5400);
    assert!(
        g.submit(Command {
            action: Pickup,
            ..trip
        })
        .unwrap_err()
        .contains("ID")
    );
}

fn path(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target");
    fs::create_dir_all(&dir).unwrap();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    dir.join(format!("{name}-{stamp}.save"))
}

#[test]
fn replay_across_pickup_and_lost_delivery_reply() {
    let save = path("repair");
    let mut first = Journal::open(&save).unwrap();
    assert!(Journal::open(&save).is_err());
    for cmd in [Join, Cache, Craft, Ford, Wait(90), Wade, Pickup] {
        first.play(A, cmd).unwrap().unwrap();
    }
    drop(first);
    let mut second = Journal::open(&save).unwrap();
    assert_eq!(
        second.game().valley().repair,
        Repair::Carrying {
            carrier: A,
            maker: Some(A)
        }
    );
    second.play(A, Home).unwrap().unwrap();
    let receipt = second.play(A, Deliver).unwrap().unwrap();
    let digest = second.digest().to_owned();
    drop(second);
    let mut third = Journal::open(&save).unwrap();
    let delivery = Command {
        actor: A,
        id: 9,
        action: Deliver,
    };
    assert_eq!(third.game().retry(delivery), Some(Ok(receipt)));
    assert!(
        third
            .game()
            .retry(Command {
                action: Cross,
                ..delivery
            })
            .unwrap()
            .is_err()
    );
    assert_eq!(third.digest(), digest);
    assert_eq!(third.play(A, Deliver).unwrap(), Ok(receipt));
    assert!(third.game().valley().memory(A).contains("made the seal"));
    third.play(B, Cross).unwrap().unwrap();
    assert_eq!(
        third.game().valley().player(B).inspection,
        Inspection::Available
    );
}

#[test]
fn replay_fails_closed_on_modified_or_torn_records() {
    let save = path("invalid");
    let mut j = Journal::open(&save).unwrap();
    j.play(A, Join).unwrap().unwrap();
    drop(j);
    let log = fs::read_to_string(&save).unwrap();
    for broken in [
        log.replace("Join", "Ridge"),
        log.trim_end().to_string(),
        String::new(),
    ] {
        fs::write(&save, &broken).unwrap();
        assert!(Journal::open(&save).is_err());
        assert_eq!(fs::read_to_string(&save).unwrap(), broken);
    }
}

fn terminal(save: &std::path::Path, script: &str) -> String {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut child = Command::new(env!("CARGO_BIN_EXE_elnath"))
        .arg(save)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(
        child.stdin.take().unwrap(),
        "{}",
        script.replace(' ', "\n").replace('_', " ")
    )
    .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn terminal_and_journal_resume_each_others_commits() {
    let save = std::env::temp_dir().join(format!("elnath-handoff-{}.save", std::process::id()));
    assert!(!save.exists());
    let first = terminal(&save, "join ridge pickup quit");
    let mut journal = Journal::open(&save).unwrap();
    assert!(first.trim_end().ends_with(journal.digest()));
    journal.play(A, Home).unwrap().unwrap();
    let repaired = journal.play(A, Deliver).unwrap().unwrap();
    drop(journal);

    let last = terminal(&save, "cross inspect check cross file quit");
    assert!(last.contains("Inspection filed"));
    let journal = Journal::open(&save).unwrap();
    assert!(last.trim_end().ends_with(journal.digest()));
    assert_eq!(
        journal.game().retry(Command {
            actor: A,
            id: 5,
            action: Deliver
        }),
        Some(Ok(repaired))
    );
    assert_eq!(
        journal.game().valley().player(A).inspection,
        Inspection::Filed
    );
    drop(journal);
    fs::remove_file(save).unwrap();
}

#[test]
fn terminal_ridge_round_trip() {
    let save = path("ridge");
    let output = terminal(
        &save,
        "join ridge pickup home deliver cross inspect check cross file quit",
    );
    assert!(output.contains("Inspection filed"));
    // The board opens on the shared world clock.
    assert!(output.contains("Day 1   Dawn   "));
    let restored = terminal(&save, "potter quit");
    assert!(restored.contains("I remember you hauling"));
    assert!(restored.contains("The potter is "));
    for transcript in [output, restored] {
        assert!(
            transcript
                .trim_end()
                .ends_with("f8223a28e02305a284c0b6a0dfb5d5e7099d217617225baf994f22e6f089bf23")
        );
    }
}

#[test]
fn terminal_ford_handoff_then_recover_from_surge() {
    let save = path("ford");
    let output = terminal(
        &save,
        "join cache craft switch join switch offer switch take ford ebb wait_181 wade ebb wade pickup home deliver cross inspect check cross file quit",
    );
    assert!(output.contains("sweeps you back"));
    assert!(output.contains("Inspection filed"));
    let restored = terminal(&save, "potter quit");
    assert!(restored.contains("Delivered by B"));
    assert!(restored.contains("I remember your stamp"));
    for transcript in [output, restored] {
        assert!(
            transcript
                .trim_end()
                .ends_with("403dc94b2e26b71880d8ecf11c3f8a62b00c035b9fc7cb6bd5f33056066457cb")
        );
    }
}

#[test]
fn release_ends_only_the_carriers_trip_and_keeps_their_seal_spent() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, A, &[Join, Cache, Craft, Ford, Wait(90), Wade]);
    r.play(&mut g, B, &[Join, Ridge]);
    let delayed_pickup = g.valley().pickup_intent();
    r.play(&mut g, A, &[Pickup]);
    assert!(r.act(&mut g, B, Release(1)).is_err());
    assert!(r.act(&mut g, A, Release(2)).is_err());
    assert_eq!(g.valley().carrier(), Some(A));
    assert_eq!(r.act(&mut g, A, Release(1)), Ok(Effect::Released));
    assert_eq!(g.valley().claim(), 2);
    assert_eq!(g.valley().player(A).seal, None);
    assert!(r.act(&mut g, A, PickupAt(2)).is_err());
    assert!(r.act(&mut g, B, delayed_pickup).is_err());
    r.play(&mut g, B, &[PickupAt(2), Home, DeliverAt(2)]);
    assert!(matches!(
        g.valley().repair,
        Repair::Open(Receipt {
            carrier: B,
            maker: None,
            ..
        })
    ));
    assert!(!g.valley().memory(A).contains("stamp"));
    assert!(r.act(&mut g, B, Release(2)).is_err());
}

#[test]
fn same_carrier_on_new_trip_rejects_old_delivery_and_release_even_after_restart() {
    let save = path("reclaim");
    let mut j = Journal::open(&save).unwrap();
    for intent in [
        Join,
        Ridge,
        Pickup,
        Home,
        Release(1),
        Ridge,
        PickupAt(2),
        Home,
    ] {
        j.play(A, intent).unwrap().unwrap();
    }
    let digest = j.digest().to_owned();
    drop(j);
    let mut j = Journal::open(&save).unwrap();
    assert_eq!(j.digest(), digest);
    let original = Command {
        actor: A,
        id: 5,
        action: Release(1),
    };
    assert_eq!(j.game().retry(original), Some(Ok(Effect::Released)));
    assert!(j.play(A, Release(1)).unwrap().is_err());
    assert!(j.play(A, Deliver).unwrap().is_err());
    assert_eq!(j.game().valley().carrier(), Some(A));
    assert_eq!(j.game().valley().claim(), 2);
    let receipt = j.play(A, DeliverAt(2)).unwrap().unwrap();
    assert!(matches!(
        receipt,
        Effect::Repaired(Receipt { carrier: A, .. })
    ));
    assert_eq!(j.play(A, DeliverAt(2)).unwrap(), Ok(receipt));
}

#[test]
fn repeated_releases_leave_both_players_a_way_back() {
    let mut g = Game::new().unwrap();
    let mut r = Run::default();
    r.play(&mut g, A, &[Join, Ridge]);
    r.play(&mut g, B, &[Join, Ridge, Pickup, Release(1)]);
    r.play(&mut g, A, &[PickupAt(2), Release(2)]);
    for a in [A, B] {
        assert!(r.act(&mut g, a, PickupAt(3)).is_err());
        r.play(&mut g, a, &[Home]);
    }
    r.play(&mut g, B, &[Ridge, PickupAt(3), Home, DeliverAt(3)]);
    assert!(matches!(
        g.valley().repair,
        Repair::Open(Receipt { carrier: B, .. })
    ));
}

#[test]
fn terminal_release_preview_is_read_only_and_waiting_ford_runner_keeps_the_stamp() {
    let save = path("waiting");
    let before = terminal(
        &save,
        "join ridge switch join cache craft ford ebb wade switch pickup quit",
    );
    let preview = terminal(&save, "release quit");
    assert!(preview.contains("Type release 1 to confirm"));
    assert_eq!(before.lines().last(), preview.lines().last());
    let confirmed = terminal(&save, "release_1 quit");
    assert!(confirmed.contains("Crate returned to the depot"));
    let finish = terminal(
        &save,
        "switch pickup home deliver cross inspect check cross file quit",
    );
    assert!(finish.contains("Delivered by B"));
    assert!(finish.contains("Seal made by B"));
    assert!(finish.contains("Inspection filed"));
    let restored = terminal(&save, "switch potter quit");
    assert!(restored.contains("You made the seal and brought me the crate"));
    assert_eq!(finish.lines().last(), restored.lines().last());
}

#[test]
fn movement_is_bounded_actor_scoped_and_replayed() {
    use elnath_sim::PositionMm;
    let save = path("move");
    let mut j = Journal::open(&save).unwrap();
    for bad in [[150, 1, 0], [i16::MIN; 3]] {
        assert!(j.play(A, Move(bad)).unwrap().is_err());
    }
    j.play(A, Move([90, -120, 0])).unwrap().unwrap();
    for _ in 0..13 {
        j.play(A, Move([0, 0, 150])).unwrap().unwrap();
    }
    assert!(j.play(A, Move([0, 0, 150])).unwrap().is_err());
    let digest = j.digest().to_owned();
    drop(j);
    let mut j = Journal::open(&save).unwrap();
    assert_eq!(j.digest(), digest);
    assert_eq!(j.game().valley().tick, 14);
    assert_eq!(
        j.game().valley().player(A).offset,
        PositionMm([90, -120, 1950])
    );
    assert_eq!(j.game().valley().player(B).offset, PositionMm::default());
    j.play(A, Join).unwrap().unwrap();
    j.play(A, Ridge).unwrap().unwrap();
    assert_eq!(j.game().valley().player(A).offset, PositionMm::default());
}

#[test]
fn potter_changes_goal_and_remembers_one_delivery_after_restart() {
    use elnath_sim::{Memory, Motivation};
    let save = path("potter");
    let mut j = Journal::open(&save).unwrap();
    let before = j.game().valley().potter();
    assert_eq!(before.motivation, Motivation::RestoreCrossing);
    assert!(before.memories.is_empty());
    for cmd in [Join, Ridge, Pickup, Home, Deliver, Deliver] {
        j.play(A, cmd).unwrap().unwrap();
    }
    drop(j);
    let j = Journal::open(&save).unwrap();
    let after = j.game().valley().potter();
    assert_eq!(after.id, before.id);
    assert_eq!(after.motivation, Motivation::KeepCrossingSafe);
    assert_eq!(
        after.memories,
        [Memory::WitnessedDelivery(Receipt {
            carrier: A,
            maker: None,
            tick: 10800
        })]
    );
}
