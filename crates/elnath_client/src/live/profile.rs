//! Release timing of a headless desktop frame. It covers CPU work only: no
//! renderer runs, so it says nothing about GPU time.
//!
//! cargo test --release --locked -p elnath_client --bins profile_ -- --ignored --nocapture --test-threads=1
use super::{
    panels,
    tests::{client, connect, frame, lines, press},
};
use crate::heap;
use bevy::{
    ecs::schedule::{Schedules, SingleThreadedExecutor},
    prelude::*,
};
use elnath_sim::Atlas;
use std::time::Instant;

const WARMUP: usize = 60;
pub(crate) const FRAMES: usize = 600;

pub(crate) struct Samples {
    us: Vec<f64>,
    allocs: u64,
}

impl Samples {
    pub(crate) fn new() -> Self {
        Self {
            us: Vec::with_capacity(FRAMES),
            allocs: 0,
        }
    }

    pub(crate) fn take(&mut self, run: impl FnOnce()) {
        let before = heap::count();
        let start = Instant::now();
        run();
        let us = start.elapsed().as_secs_f64() * 1e6;
        self.allocs += heap::count() - before;
        self.us.push(us);
    }

    pub(crate) fn print(mut self, name: &str) {
        let n = self.us.len();
        self.us.sort_by(f64::total_cmp);
        println!(
            "| {name} | {:.2} | {:.2} | {:.1} |",
            self.us[n / 2],
            self.us[n * 95 / 100],
            self.allocs as f64 / n as f64
        );
    }
}

/// Keep every system on this thread, where `heap` can count it.
pub(crate) fn single_threaded(app: &mut App) {
    for (_, schedule) in app.world_mut().resource_mut::<Schedules>().iter_mut() {
        schedule.set_executor(SingleThreadedExecutor::new());
    }
}

/// The HUD panels' own `Update` systems, to run on a live desktop's world.
fn panel_update() -> Schedule {
    let mut app = App::new();
    panels::register(&mut app);
    let mut schedules = app.world_mut().resource_mut::<Schedules>();
    let mut update = schedules.remove(Update).unwrap();
    update.set_executor(SingleThreadedExecutor::new());
    update
}

#[test]
#[ignore = "release timing profile"]
fn profile_frames() {
    println!("| Operation | p50 us | p95 us | Allocs/op |\n|---|---|---|---|");
    for (panel, key) in [
        ("panels closed", None),
        ("civics open", Some(KeyCode::KeyB)),
        ("plots open", Some(KeyCode::KeyY)),
    ] {
        for online in [false, true] {
            let (mut app, mut server) = if online {
                let atlas = Atlas::new(crate::REGION.seed, 1, elnath_worldgen::generate).unwrap();
                let (app, server) = connect(atlas, "en-US");
                (app, Some(server))
            } else {
                (client(), None)
            };
            single_threaded(&mut app);
            let mut pump = || {
                if let Some(server) = &mut server {
                    server.update();
                }
            };
            for _ in 0..WARMUP {
                frame(&mut app, 17);
                pump();
            }
            if let Some(key) = key {
                let closed = lines(&mut app);
                press(&mut app, key);
                frame(&mut app, 17);
                pump();
                assert!(lines(&mut app).len() > closed.len() + 40, "{panel}");
            }
            let mut panels = panel_update();
            panels.run(app.world_mut());
            let (mut whole, mut own) = (Samples::new(), Samples::new());
            for _ in 0..FRAMES {
                whole.take(|| frame(&mut app, 17));
                pump();
                own.take(|| panels.run(app.world_mut()));
            }
            assert_eq!(app.should_exit(), None);
            let mode = if online { "online" } else { "solo" };
            whole.print(&format!("{mode}, {panel}: whole headless frame"));
            own.print(&format!("{mode}, {panel}: panel `Update` systems"));
        }
    }
}
