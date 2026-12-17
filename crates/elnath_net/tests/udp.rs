//! The same protocol over a real UDP socket on loopback.
mod common;

use bevy_app::App;
use common::{KEY, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::*;
use std::net::UdpSocket;
use std::time::Duration;

/// Datagrams cross the kernel, so each frame waits a moment for delivery.
fn until(
    server: &mut App,
    client: &mut App,
    what: &str,
    mut done: impl FnMut(&mut App, &mut App) -> bool,
) {
    for _ in 0..600 {
        if done(server, client) {
            return;
        }
        client.update();
        server.update();
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("timed out waiting for {what}");
}

#[test]
fn a_client_joins_moves_and_converges_over_loopback_udp() {
    // A port the system has just handed out and released.
    let port = UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .unwrap()
        .port();
    let bundle = hamlet();
    let sim = Simulation::new(&bundle, 1).unwrap();
    let listen = token(1, port);
    let Authentication::Manual { server_addr, .. } = listen else {
        unreachable!()
    };
    let mut server = manual(server(sim, KEY, Some(server_addr)));
    server
        .world_mut()
        .resource_mut::<ZoneServer>()
        .set_region(bundle.region.id);
    let mut client = manual(client());
    join_udp(&mut client, token(1, port)).unwrap();
    until(&mut server, &mut client, "a seat", |_, client| {
        ZoneView::read(client).me().is_some()
    });
    let first = ZoneView::read(&mut client);
    let owner = first.owner.as_ref().unwrap();
    assert_eq!(owner.region, Some(bundle.region.id));
    assert_eq!(
        owner.material,
        server
            .world()
            .resource::<ZoneServer>()
            .sim()
            .material(first.me().unwrap())
    );
    assert_eq!(owner.work_ticks, [60, 120]);
    let start = first.me().unwrap().0;

    let seq = submit(&mut client, RegionIntent::Move([0, 0, 75]), 20).unwrap();
    until(&mut server, &mut client, "the walk", |_, client| {
        ZoneView::read(client)
            .owner
            .is_some_and(|owner| owner.seq == seq && owner.remaining == 0)
    });
    until(&mut server, &mut client, "convergence", |server, client| {
        let mut zone = server.world_mut().resource_mut::<ZoneServer>();
        zone.pause(true);
        let stamp = ZoneStamp {
            tick: zone.sim().tick(),
            digest: zone.sim().digest().unwrap(),
        };
        let truth = zone.visible_to(0);
        let view = ZoneView::read(client);
        view.stamp == Some(stamp) && view.poses == truth
    });
    let zone = server.world().resource::<ZoneServer>();
    let [x, _, z] = ZoneView::read(&mut client).me().unwrap().0;
    assert_eq!([x, z], [start[0], start[2] + 20 * 75]);
    assert_eq!(zone.fault(), None);
    let replayed = replay(&bundle, 1, zone.frames()).unwrap();
    assert_eq!(replayed.digest().unwrap(), zone.sim().digest().unwrap());
    leave(&mut client);
    until(&mut server, &mut client, "departure", |server, _| {
        let zone = server.world().resource::<ZoneServer>();
        !zone.connected(0) && !zone.visible_to(0).contains_key(&Who::Actor(0))
    });
}
