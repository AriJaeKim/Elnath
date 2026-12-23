//! A zone asks its worker only for connected players, within the cache, and a
//! dropped zone waits for no worker and leaves none behind.
//! One test per binary: see `convergence.rs`.
mod common;
#[path = "common/gate.rs"]
mod gate;

use bevy_app::App;
use common::{HOME, KEY, SEATS, hamlet, manual, source, token};
use elnath_net::*;
use elnath_sim::*;
use elnath_worldgen::SERVER_PREFETCH_WORKERS;
use gate::{Gate, wait_until};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};

const ROUNDS: usize = 8;

/// What the worker shares with the test. Its closure holds one reference.
#[derive(Default)]
struct Worker {
    gate: Gate,
    asked: Mutex<Vec<RegionId>>,
}

impl Worker {
    fn asked(&self) -> Vec<RegionId> {
        self.asked.lock().unwrap().clone()
    }
}

/// A hamlet is so small that every neighbour is near from the start.
fn serve() -> (App, Arc<Worker>) {
    let mut app = server(hamlet(2), KEY, SEATS, None);
    let worker = Arc::<Worker>::default();
    let shared = Arc::clone(&worker);
    prefetch_regions(&mut app, SERVER_PREFETCH_WORKERS, move |id| {
        shared.asked.lock().unwrap().push(id);
        shared.gate.pass();
        source(id)
    });
    (manual(app), worker)
}

fn pump(client: &mut App, server: &mut App, frames: usize) {
    for _ in 0..frames {
        client.update();
        server.update();
    }
}

fn join(server: &mut App) -> App {
    let mut client = manual(client());
    join_local(&mut client, server, token(1, 4000)).unwrap();
    for _ in 0..10 * TICKS_PER_SECOND {
        pump(&mut client, server, 1);
        if ZoneView::read(&mut client).me().is_some() {
            return client;
        }
    }
    panic!("no seat");
}

fn zone(server: &App) -> &ZoneServer {
    server.world().resource::<ZoneServer>()
}

/// The worker's closure is freed when its thread ends.
fn ended(worker: &Arc<Worker>) {
    wait_until("a worker to end", || Arc::strong_count(worker) == 1);
}

#[test]
fn a_zone_prefetches_for_players_alone_and_drops_without_waiting() {
    let (mut server, worker) = serve();
    // Nobody is seated, so both bodies stand near borders for nothing.
    for _ in 0..60 {
        server.update();
    }
    assert_eq!(worker.asked(), []);

    // The zone keeps ticking behind a worker that is stuck.
    let mut client = join(&mut server);
    wait_until("the first request", || !worker.asked().is_empty());
    let tick = zone(&server).atlas().tick();
    pump(&mut client, &mut server, 60);
    assert_eq!(zone(&server).atlas().tick(), tick + 60);
    assert_eq!(worker.asked().len(), 1);

    // One region at a time, each neighbour once, and then no more.
    worker.gate.open();
    wait_until("every neighbour", || {
        pump(&mut client, &mut server, 1);
        zone(&server).atlas().prefetched().count() == PREFETCH_CACHE_MAX
    });
    pump(&mut client, &mut server, 60);
    let asked = worker.asked();
    assert_eq!(asked.len(), PREFETCH_CACHE_MAX);
    let different: BTreeSet<_> = asked.into_iter().collect();
    assert_eq!(different.len(), PREFETCH_CACHE_MAX);
    assert!(!different.contains(&HOME));
    assert_eq!(zone(&server).fault(), None);
    drop(server);
    ended(&worker);

    // Servers that come and go: idle, then in the middle of a region.
    for _ in 0..ROUNDS {
        let (mut server, worker) = serve();
        server.update();
        drop(server);
        ended(&worker);
        assert_eq!(worker.asked(), []);
    }
    let mut stuck = Vec::new();
    for _ in 0..ROUNDS {
        let (mut server, worker) = serve();
        let client = join(&mut server);
        wait_until("a request", || !worker.asked().is_empty());
        // The gate is shut, so a drop that waited would never return.
        drop((server, client));
        assert_eq!(Arc::strong_count(&worker), 2);
        stuck.push(worker);
    }
    for worker in &stuck {
        worker.gate.open();
    }
    for worker in &stuck {
        ended(worker);
        // The region it was on, and none of those queued behind it.
        assert_eq!(worker.asked().len(), 1);
    }
}
