//! The same protocol over a real UDP socket on loopback.
mod common;

use bevy_app::{App, PostUpdate, PreUpdate};
use bevy_ecs::prelude::*;
use common::{HOME, KEY, SEATS, addr, hamlet, manual, token};
use elnath_net::*;
use elnath_sim::*;
use lightyear::prelude::{ConnectionSystems, Link, LinkOf, LinkSystems};
use std::net::UdpSocket;
use std::time::Duration;

/// Drop one encrypted datagram after reliable transport has queued it.
/// Count the client side independently of the server meter.
#[derive(Resource, Default)]
struct Traffic {
    lose_next: bool,
    dropped: usize,
    sent: u64,
    received: u64,
}

fn send(mut links: Query<&mut Link>, mut traffic: ResMut<Traffic>) {
    for mut link in &mut links {
        if traffic.lose_next && link.send.pop().is_some() {
            traffic.dropped += 1;
            traffic.lose_next = false;
        }
        traffic.sent += link.send.iter().map(|p| p.len() as u64).sum::<u64>();
    }
}

fn receive(links: Query<&Link>, mut traffic: ResMut<Traffic>) {
    for link in &links {
        traffic.received += link.recv.iter().map(|p| p.len() as u64).sum::<u64>();
    }
}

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
    let bundle = common::source(HOME).unwrap();
    let sim = hamlet(2);
    let mut server = manual(server(sim, KEY, SEATS, Some(addr(port))));
    let mut client = manual(client());
    client
        .init_resource::<Traffic>()
        .add_systems(
            PreUpdate,
            receive
                .after(LinkSystems::Receive)
                .before(ConnectionSystems::Receive),
        )
        .add_systems(
            PostUpdate,
            send.after(ConnectionSystems::Send)
                .before(LinkSystems::Send),
        );
    join_udp(&mut client, token(1, port)).unwrap();
    until(&mut server, &mut client, "a seat", |_, client| {
        ZoneView::read(client).me().is_some()
    });
    let first = ZoneView::read(&mut client);
    let owner = first.owner.as_ref().unwrap();
    assert_eq!(owner.region, Some(HOME));
    assert_eq!(
        owner.material,
        server
            .world()
            .resource::<ZoneServer>()
            .sim(0)
            .unwrap()
            .material(first.me().unwrap())
    );
    assert_eq!(owner.work_ticks, [60, 120]);
    let start = first.me().unwrap().0;

    let mut prediction = Prediction::new(&bundle.region, owner).unwrap();
    let walk = RegionIntent::Move([0, 0, 75]);
    let seq = submit(&mut client, walk, 20).unwrap();
    prediction.submitted(seq, walk, 20);
    client.world_mut().resource_mut::<Traffic>().lose_next = true;
    // Delay the server for three frames. The local walk starts immediately.
    for step in 1..=3 {
        client.update();
        assert_eq!(prediction.frame(TICK, owner).0[2], start[2] + step * 75);
    }
    assert_eq!(client.world().resource::<Traffic>().dropped, 1);
    assert_eq!(
        server
            .world()
            .resource::<ZoneServer>()
            .sim(0)
            .unwrap()
            .actor(0)
            .unwrap()
            .0,
        start
    );
    let mut latest = PositionMm(start);
    until(&mut server, &mut client, "the walk", |_, client| {
        let state = ZoneView::read(client).owner.unwrap();
        latest = prediction.frame(TICK, &state);
        state.seq == seq && state.remaining == 0
    });
    let final_owner = ZoneView::read(&mut client).owner.unwrap();
    for _ in 0..60 {
        latest = prediction.frame(TICK, &final_owner);
    }
    assert_eq!(latest, final_owner.body.position);
    until(
        &mut server,
        &mut client,
        "bandwidth interval",
        |server, _| {
            let m = server.world().resource::<ZoneServer>().metrics();
            m.samples == 60 && m.sent_bytes_per_second > 0 && m.received_bytes_per_second > 0
        },
    );
    let m = server.world().resource::<ZoneServer>().metrics();
    assert_eq!(m.connected_clients, 1);
    assert!(m.p50_us <= m.p95_us && m.p95_us <= m.max_us && m.max_us > 0);
    // Allow the last client datagrams to reach the server, then pump just the
    // client until it observes the final server datagram.
    until(
        &mut server,
        &mut client,
        "payload counters",
        |server, client| {
            let m = server.world().resource::<ZoneServer>().metrics();
            let traffic = client.world().resource::<Traffic>();
            m.total_received_bytes == traffic.sent
        },
    );
    let sent = server
        .world()
        .resource::<ZoneServer>()
        .metrics()
        .total_sent_bytes;
    for _ in 0..60 {
        client.update();
        if client.world().resource::<Traffic>().received == sent {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(client.world().resource::<Traffic>().received, sent);
    until(&mut server, &mut client, "convergence", |server, client| {
        let mut zone = server.world_mut().resource_mut::<ZoneServer>();
        zone.pause(true);
        let stamp = ZoneStamp {
            bridge: zone.atlas().bridge(),
            tick: zone.atlas().tick(),
            digest: zone.atlas().digest().unwrap(),
            rules_digest: zone.atlas().rules_digest(),
            world_id: zone.world_id(),
            world_generation: zone.world_generation(),
        };
        let truth = zone.visible_to(0);
        let view = ZoneView::read(client);
        view.stamp == Some(stamp) && view.poses == truth
    });
    let zone = server.world().resource::<ZoneServer>();
    let [x, _, z] = ZoneView::read(&mut client).me().unwrap().0;
    assert_eq!([x, z], [start[0], start[2] + 20 * 75]);
    assert_eq!(zone.fault(), None);
    let replayed = replay(hamlet(2), zone.frames()).unwrap();
    assert_eq!(replayed.digest().unwrap(), zone.atlas().digest().unwrap());
    refused_peer(&mut server, &mut client, port);
    server.world_mut().resource_mut::<ZoneServer>().pause(false);
    observe_peer(&mut server, &mut client, port, start[2]);
    leave(&mut client);
    until(&mut server, &mut client, "departure", |server, _| {
        let zone = server.world().resource::<ZoneServer>();
        zone.metrics().connected_clients == 0
            && !zone.connected(0)
            && !zone.visible_to(0).contains_key(&Who::Actor(0))
    });
}

/// Links the server has opened since the counter was installed.
#[derive(Resource, Default)]
struct Opened(usize);

/// A refused UDP peer may still send datagrams until it notices the close, and may
/// retry while netcode holds its client id. Neither may leave another link behind
/// on the paused server.
fn refused_peer(server: &mut App, viewer: &mut App, port: u16) {
    server.init_resource::<Opened>();
    server.add_observer(|_: On<Add<LinkOf>>, mut opened: ResMut<Opened>| opened.0 += 1);
    let links = |server: &mut App| {
        let world = server.world_mut();
        world.query::<&LinkOf>().iter(world).count()
    };
    let mut rival = manual(client());
    join_udp(&mut rival, common::seat(&SEATS, Some(0), 41, port)).unwrap();
    assert_eq!(links(server), 1);
    until(server, viewer, "occupied seat refusal", |server, _| {
        rival.update();
        server.world().resource::<ZoneServer>().refused() == 1
    });
    assert_eq!(links(server), 1);
    // Two retries from new ports inside the 3 s hold. Netcode ignores both.
    for attempt in 0..2 {
        let before = server.world().resource::<Opened>().0;
        let mut retry = manual(client());
        join_udp(&mut retry, common::seat(&SEATS, Some(0), 41, port)).unwrap();
        let mut left = 40;
        until(server, viewer, "retry of a held client id", |server, _| {
            rival.update();
            retry.update();
            assert_eq!(links(server), 1, "attempt {attempt}");
            left -= 1;
            left == 0
        });
        assert!(server.world().resource::<Opened>().0 > before);
        assert_eq!(server.world().resource::<ZoneServer>().refused(), 1);
    }
    until(server, viewer, "refused peer disconnect", |server, _| {
        rival.update();
        assert_eq!(links(server), 1);
        Owner::disconnected(&rival)
    });

    // Once the hold ends, a retry reaches admission again. Its handshake owns a
    // second link until the refusal closes it.
    let mut left = common::udp::NETCODE_TIMEOUT_UPDATES;
    until(server, viewer, "end of the client id hold", |_, _| {
        left -= 1;
        left == 0
    });
    let mut retry = manual(client());
    join_udp(&mut retry, common::seat(&SEATS, Some(0), 41, port)).unwrap();
    until(server, viewer, "second refusal", |server, _| {
        retry.update();
        server.world().resource::<ZoneServer>().refused() == 2
    });
    assert_eq!(links(server), 1);

    // Netcode reports the two long datagrams as errors and drops the others
    // without a word. No link may outlive the frame that read it.
    let before = server.world().resource::<Opened>().0;
    // All four sockets stay bound until the count is checked, so the system
    // cannot hand a later one an earlier one's port.
    let sockets = [&[0; 1078][..], &[7; 64], &[7], &[]].map(|junk| {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.send_to(junk, addr(port)).unwrap();
        socket
    });
    until(server, viewer, "malformed datagrams", |server, _| {
        assert_eq!(links(server), 1);
        server.world().resource::<Opened>().0 == before + 4
    });
    drop(sockets);
    assert_eq!(ZoneView::read(&mut rival), ZoneView::default());
    assert_eq!(ZoneView::read(viewer).owner.unwrap().slot, 0);
    assert!(server.world().resource::<ZoneServer>().connected(0));
}

/// Sample the second player's movement twice per server tick. A direct pose
/// copy could reach the right endpoint but would skip all fractional steps.
fn observe_peer(server: &mut App, viewer: &mut App, port: u16, start_z: i32) {
    let mut peer = manual(client());
    join_udp(&mut peer, token(2, port)).unwrap();
    let who = Who::Actor(1);
    until(server, viewer, "second player", |server, viewer| {
        peer.update();
        server
            .world()
            .resource::<ZoneServer>()
            .metrics()
            .connected_clients
            == 2
            && ZoneView::read(viewer).poses.contains_key(&who)
            && ZoneView::read(&mut peer).me().is_some()
    });
    let mut remote = RemotePoses::default();
    let mut last = start_z;
    let mut fractional = false;
    submit(&mut peer, RegionIntent::Move([0, 0, 75]), 12).unwrap();
    until(server, viewer, "interpolated movement", |_, viewer| {
        peer.update();
        let view = ZoneView::read(viewer);
        let tick = view.stamp.unwrap().tick;
        for _ in 0..2 {
            remote.frame(TICK / 2, tick, Who::Actor(0), &view.poses);
            let z = remote.sample(who).unwrap().0[2];
            assert!((last..=start_z + 900).contains(&z));
            fractional |= (z - start_z) % 75 != 0;
            last = z;
        }
        last == start_z + 900
    });
    assert!(fractional);
    leave(&mut peer);
    until(server, viewer, "second departure", |server, _| {
        peer.update();
        server
            .world()
            .resource::<ZoneServer>()
            .metrics()
            .connected_clients
            == 1
    });
}
