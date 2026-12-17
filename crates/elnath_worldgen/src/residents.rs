use elnath_core::{
    Background, BuildingKind, LotId, Memory, Motivation, Npc, NpcId, Personality, Resident,
};
use symbios_ground::derive_tile_seed;

const NAMES: [&str; 16] = [
    "Aya", "Jun", "Mio", "Ren", "Toma", "Sora", "Nao", "Kiri", "Yui", "Haru", "Aki", "Rin",
    "Kaede", "Mina", "Kei", "Riku",
];
const FAMILIES: [&str; 8] = [
    "Amano", "Kawase", "Endo", "Mori", "Tsuda", "Arai", "Kubo", "Shiba",
];
const TRAITS: [Personality; 4] = [
    Personality::Patient,
    Personality::Curious,
    Personality::Cautious,
    Personality::Sociable,
];

pub fn seed_resident(seed: u64, home: LotId, kinds: &[BuildingKind]) -> Resident {
    let slot = usize::from(home.slot);
    let roll = derive_tile_seed(seed, i32::from(home.slot), -1);
    // Odd strides permute all sixteen given names without replacement.
    let first = ((seed & 15) as usize + slot * (((seed >> 4) & 15) as usize | 1)) % NAMES.len();
    let family = (roll as usize >> 8) % FAMILIES.len();
    let primary = roll as usize % TRAITS.len();
    let secondary = (primary + 1 + ((roll >> 2) % 3) as usize) % TRAITS.len();
    let variant = ((roll >> 16) % 3) as usize;

    // Smiths live above their own shops. Some cottage residents work at
    // those shops making clay moulds, while growers tend their home plots.
    let (background, motivation, history, drive, work) = if kinds[slot] == BuildingKind::Forge {
        let (past, goal) = [
            (
                "Repaired axles for a mountain caravan.",
                "Teach a new hand to forge a wheel rim before the next crossing.",
            ),
            (
                "Inherited a travelling smith's worn tongs.",
                "Train a successor who can keep the family tools in use.",
            ),
            (
                "Learned to temper steel at a riverside camp.",
                "Help an apprentice make a blade that holds its edge.",
            ),
        ][variant];
        (
            Background::TravellingSmith,
            Motivation::TeachAnApprentice,
            past,
            goal,
            slot,
        )
    } else if roll & 0x1000 != 0 {
        let (past, goal) = [
            (
                "Cast clay bells beside a ferry landing.",
                "Teach a child to cast a bell for the ferry.",
            ),
            (
                "Lost a riverbank kiln to a spring flood.",
                "Train a partner to build a kiln above the flood line.",
            ),
            (
                "Made crucibles from river silt for a village smith.",
                "Show an apprentice how to fire a crucible without cracks.",
            ),
        ][variant];
        let mut shops = kinds
            .iter()
            .enumerate()
            .filter(|(_, kind)| **kind == BuildingKind::Forge);
        let count = shops.clone().count();
        let (shop, _) = shops
            .nth(((roll >> 24) % count as u64) as usize)
            .expect("layout pins one forge");
        (
            Background::RiverPotter,
            Motivation::TeachAnApprentice,
            past,
            goal,
            shop,
        )
    } else {
        let (past, goal) = [
            (
                "Grew up gleaning barley on steep terraces.",
                "Store a winter sack of grain for each household.",
            ),
            (
                "Saved seed through a hillside drought.",
                "Grow enough hardy beans to share seed with every neighbour.",
            ),
            (
                "Tended an orchard above the valley.",
                "Dry enough fruit for the village to eat through the thaw.",
            ),
        ][variant];
        (
            Background::HillFarmer,
            Motivation::FeedNeighbours,
            past,
            goal,
            slot,
        )
    };
    Resident {
        npc: Npc {
            id: NpcId::Resident(home),
            personality: TRAITS[primary],
            background,
            motivation,
            memories: vec![Memory::Settled(home)],
        },
        name: format!("{} {}", NAMES[first], FAMILIES[family]),
        secondary_trait: TRAITS[secondary],
        history: history.into(),
        daily_drive: drive.into(),
        home,
        workplace: LotId {
            slot: work as u8,
            ..home
        },
    }
}
