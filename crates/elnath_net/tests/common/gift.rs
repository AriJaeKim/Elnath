//! A place in a generated world where a gift stays possible for minutes.
use elnath_sim::{Atlas, Item, NpcId, RegionIntent::*};

pub const SEED: u64 = 8;
/// Resident 8 stands still from tick 3,824 to tick 12,780.
const RESIDENT: usize = 8;
const SETTLED: u64 = 3_830;
const ITEMS: usize = 5;
/// Where to leave the street the player starts on, clear of the houses.
const CORNER: [i32; 2] = [83_400, 46_000];

/// One player holding `ITEMS` raw materials within reach of that resident.
pub fn beside_a_resident() -> (Atlas, NpcId) {
    let mut atlas = elnath_net::load_atlas(None, SEED, 1).unwrap();
    while items(&atlas).len() < ITEMS {
        assert!(atlas.tick() < SETTLED, "gathering timed out");
        atlas.step(&[Gather]).unwrap();
    }
    while atlas.tick() < SETTLED {
        atlas.step(&[Move([0; 3])]).unwrap();
    }
    let npc = atlas.region([0, 0]).unwrap().residents()[RESIDENT]
        .profile
        .id;
    let mut turned = false;
    while atlas.check(0, Gift(npc, 0)).is_err() {
        assert!(atlas.tick() < SETTLED + 900, "could not reach the resident");
        let sim = atlas.region([0, 0]).unwrap();
        let [px, _, pz] = sim.actor(0).unwrap().0;
        let [rx, _, rz] = sim.residents()[RESIDENT].position().0;
        let [x, z] = if turned { [rx, rz] } else { CORNER };
        let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
        let distance = (dx * dx + dz * dz).isqrt() + 1;
        turned |= distance < 200;
        let step = [(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16];
        atlas.step(&[Move(step)]).unwrap();
    }
    (atlas, npc)
}

pub fn items(atlas: &Atlas) -> &[Item] {
    let sim = atlas.region([0, 0]).unwrap();
    sim.inventory(0).unwrap().items()
}

/// Gifts the resident remembers from the player.
pub fn gifts(atlas: &Atlas) -> u32 {
    let resident = &atlas.region([0, 0]).unwrap().residents()[RESIDENT];
    resident.routine.people.get(&0).map_or(0, |p| p.gifts)
}
