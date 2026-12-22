//! A returning player has earned a confidence. A second link has not.
mod common;

use common::{KEY, SEATS, manual, token};
use elnath_net::*;
use elnath_sim::{RegionIntent::*, *};

const IDLE: RegionIntent = Move([0; 3]);

fn village(id: RegionId) -> Result<WorldBundle, &'static str> {
    let mut region = common::source(id)?.region;
    region.settlement.plaza = Some(Paving {
        centre: PositionMm([15_000, 0, 24_000]),
        size_xz_mm: [4_800; 2],
    });
    region.settlement.buildings[0].resident.npc.personality = Personality::Sociable;
    WorldBundle::new(region).map_err(|_| "invalid village")
}

fn approach(atlas: &mut Atlas, resident: usize) -> NpcId {
    for _ in 0..3600 {
        let sim = atlas.region([0, 0]).unwrap();
        let target = &sim.residents()[resident];
        let [x, _, z] = target.position().0;
        let [px, _, pz] = sim.actor(1).unwrap().0;
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        let distance = (dx * dx + dz * dz).isqrt() + 1;
        if distance <= 1100 {
            return target.profile.id;
        }
        let step = Move([(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16]);
        atlas.step(&[step, step]).unwrap();
    }
    panic!("resident {resident} out of reach");
}

#[test]
fn trusted_help_sends_private_news_only_to_its_owner() {
    let seed = (0..10_000)
        .find(|&seed| {
            (0..8).all(|period| {
                WorldClock::at_second(seed, period * WEATHER_PERIOD_SECONDS).weather
                    <= Weather::Breeze
            })
        })
        .unwrap();
    let mut atlas = Atlas::new(seed, 2, village).unwrap();
    // Two raw gifts earn the speaker's trust. Give the witness an episode
    // to share at the plaza before the clients join.
    for _ in 0..2 {
        let ticks = atlas
            .region([0, 0])
            .unwrap()
            .task_ticks(1, Task::Gather)
            .unwrap();
        for _ in 0..ticks {
            atlas.step(&[IDLE, Gather]).unwrap();
        }
    }
    let ren = approach(&mut atlas, 0);
    atlas.step(&[IDLE, Help(ren)]).unwrap();
    for _ in 0..(DAY_SECONDS * u64::from(TICKS_PER_SECOND)) {
        if !atlas.region([0, 0]).unwrap().residents()[1]
            .routine
            .heard
            .is_empty()
        {
            break;
        }
        atlas.step(&[]).unwrap();
    }
    let mio = approach(&mut atlas, 1);
    for _ in 0..2 {
        atlas.step(&[IDLE, Gift(mio, 0)]).unwrap();
    }
    let sim = atlas.region([0, 0]).unwrap();
    assert_eq!(
        sim.reply(1, Help(mio)),
        Some(Dialogue::NewsHelp { witness: "Ren" })
    );
    assert!(sim.residents()[1].routine.confidences(0).is_empty());
    let save = atlas.save().unwrap();
    let mut server = manual(server(atlas, KEY, SEATS, None));
    let mut clients = [manual(client()), manual(client())];
    for (slot, client) in clients.iter_mut().enumerate() {
        join_local(client, &mut server, token(slot as u64 + 1, 4000)).unwrap();
    }
    let mut submitted = false;
    for _ in 0..600 {
        for client in &mut clients {
            client.update();
        }
        server.update();
        let [Some(a), Some(b)] = clients.each_mut().map(|c| ZoneView::read(c).owner) else {
            continue;
        };
        if !submitted {
            for client in &mut clients {
                assert_eq!(submit(client, Help(mio), 1), Some(1));
            }
            submitted = true;
        } else if a.seq == 1 && b.seq == 1 {
            assert_eq!(a.rejected, None);
            assert_eq!(b.rejected, None);
            assert_eq!(
                a.help,
                Some(HelpReply {
                    resident: 1,
                    line: HelpLine::Offer(a.commissions[1].unwrap())
                })
            );
            assert_eq!(
                b.help,
                Some(HelpReply {
                    resident: 1,
                    line: HelpLine::NewsHelp(0)
                })
            );
            let zone = server.world().resource::<ZoneServer>();
            // The slot on the wire names the witness the simulation words.
            let sim = zone.sim(1).unwrap();
            let Some(HelpReply {
                line: HelpLine::NewsHelp(slot),
                ..
            }) = b.help
            else {
                unreachable!()
            };
            assert_eq!(
                sim.reply(1, Help(mio)),
                Some(Dialogue::NewsHelp {
                    witness: &sim.residents()[usize::from(slot)].profile.name
                })
            );
            let replayed = replay(Atlas::restore(village, &save).unwrap(), zone.frames()).unwrap();
            assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
            return;
        }
    }
    panic!("missing owner acknowledgements");
}
