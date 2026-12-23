//! Exercise both maker encodings on the binary owner channel.
mod common;

use bevy_replicon::postcard;
use common::{HOME, KEY, SEATS, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::{
    BUY_COST, DAY_SECONDS, ItemKind, ListingId, LotId, Maker, RegionIntent::*, TICKS_PER_SECOND,
};

#[test]
fn binary_makers_keep_the_next_field_and_reserve_the_resident_tag() {
    let lot = LotId {
        region: HOME,
        slot: 1,
    };
    for maker in [Maker::Actor(0), Maker::Actor(42), Maker::Resident(lot)] {
        let mut buf = [0; 64];
        let bytes = postcard::to_slice(&(maker, 99_u32), &mut buf).unwrap();
        assert_eq!(
            postcard::from_bytes::<(Maker, u32)>(bytes).unwrap(),
            (maker, 99)
        );
    }
    #[cfg(target_pointer_width = "64")]
    assert!(postcard::to_slice(&Maker::Actor(usize::MAX), &mut [0; 64]).is_err());
}

#[test]
fn seated_purchase_converges_with_both_maker_types_in_owner_state() {
    let mut atlas = hamlet(1);
    let second = u64::from(TICKS_PER_SECOND);
    for (intent, seconds) in [
        (Gather, 2),
        (Craft(ItemKind::WayfarerRation), 2),
        (Gather, BUY_COST as u64),
    ] {
        for _ in 0..seconds * second {
            atlas.step(&[intent]).unwrap();
        }
    }
    while atlas.region([0, 0]).unwrap().market().is_empty() {
        assert!(atlas.tick() < DAY_SECONDS * second);
        atlas.step(&[]).unwrap();
    }
    let mut server = manual(server(atlas, KEY, SEATS, None));
    let mut client = manual(client());
    join_local(&mut client, &mut server, token(1, 4000)).unwrap();
    for _ in 0..10 * TICKS_PER_SECOND {
        client.update();
        server.update();
        if ZoneView::read(&mut client).owner.is_some() {
            break;
        }
    }
    let zone = server.world().resource::<ZoneServer>();
    let piece = zone.sim(0).unwrap().market()[0];
    let listing = ListingId::of(piece).unwrap();
    let seq = submit(
        &mut client,
        Buy {
            payment: [1, 2, 3],
            listing,
        },
        1,
    )
    .unwrap();
    for _ in 0..10 * TICKS_PER_SECOND {
        client.update();
        server.update();
        let view = ZoneView::read(&mut client);
        let Some(owner) = view.owner else { continue };
        if owner.seq != seq || owner.remaining != 0 {
            continue;
        }
        server.world_mut().resource_mut::<ZoneServer>().pause(true);
        let zone = server.world().resource::<ZoneServer>();
        let digest = zone.atlas().digest().unwrap();
        if view.stamp.is_some_and(|s| s.digest == digest) {
            assert_eq!(zone.fault(), None);
            assert!(owner.met.is_empty(), "a stall purchase is not a meeting");
            assert_eq!(&owner.inventory, zone.sim(0).unwrap().inventory(0).unwrap());
            let items = owner.inventory.items();
            assert_eq!(items[0].provenance.unwrap().maker_id, Maker::Actor(0));
            assert_eq!(items[1], piece);
            assert_eq!(
                items[1].provenance.unwrap().maker_id,
                Maker::Resident(listing.maker)
            );
            assert!(!zone.sim(0).unwrap().market().contains(&piece));
            return;
        }
    }
    panic!("purchase and server digest did not converge");
}
