//! Manual-time two-client fixture shared by the convergence and WAN tests.
use super::token;
use bevy_app::App;
use elnath_net::*;
use elnath_sim::{MM_PER_TICK, RegionIntent, RegionIntent::Move, TICKS_PER_SECOND, Task};

/// South of the cottage wall: clay underfoot, the cottage within reach.
pub const CLAY_PIT: [i32; 2] = [11_000, 15_450];
/// One and a half metres east of the clay: reeds, the cottage still within reach.
pub const REED_BED: [i32; 2] = [12_500, 15_450];
/// Open ground two cells south of the cottage, outside its area of interest.
pub const FAR_SOUTH: [i32; 2] = [14_950, 26_000];
/// Frames for anything already sent to arrive.
pub const SETTLE: usize = 12;

/// The server and both clients. Each frame advances every app by one tick of
/// manual time, so nothing here depends on the wall clock.
pub struct Net {
    pub server: App,
    pub clients: [App; 2],
}

impl Net {
    pub fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            for client in &mut self.clients {
                client.update();
            }
            self.server.update();
        }
    }

    pub fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    pub fn view(&mut self, who: usize) -> ZoneView {
        ZoneView::read(&mut self.clients[who])
    }

    pub fn owner(&mut self, who: usize) -> Option<OwnerState> {
        self.view(who).owner
    }

    /// Pump until `done`, or fail after ten seconds of frames.
    pub fn until(&mut self, what: &str, mut done: impl FnMut(&mut Net) -> bool) {
        for _ in 0..10 * TICKS_PER_SECOND {
            if done(self) {
                return;
            }
            self.pump(1);
        }
        panic!("timed out waiting for {what}");
    }

    pub fn join(&mut self, who: usize) {
        join_local(
            &mut self.clients[who],
            &mut self.server,
            token(who as u64 + 1, 4000),
        )
        .unwrap();
        self.until("a seat", |net| {
            let view = net.view(who);
            view.me().is_some() && view.stamp.is_some()
        });
    }

    /// Submit and pump until the server has run the whole hold.
    pub fn run(&mut self, who: usize, intent: RegionIntent, ticks: u16) -> u32 {
        let seq = submit(&mut self.clients[who], intent, ticks).unwrap();
        self.until("a submission to finish", |net| {
            net.owner(who)
                .is_some_and(|owner| owner.seq == seq && owner.remaining == 0)
        });
        self.pump(SETTLE);
        seq
    }

    pub fn me(&mut self, who: usize) -> [i32; 3] {
        self.view(who).me().expect("own body replicated").0
    }

    /// Walk in straight segments from replicated positions alone.
    pub fn walk(&mut self, who: usize, route: &[[i32; 2]]) {
        for &[x, z] in route {
            for _ in 0..40 {
                let [px, _, pz] = self.me(who);
                let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
                let distance = (dx * dx + dz * dz).isqrt() + 1;
                if distance <= 40 {
                    break;
                }
                let stride = distance.min(i64::from(MM_PER_TICK));
                let step = [
                    (dx * stride / distance) as i16,
                    0,
                    (dz * stride / distance) as i16,
                ];
                let ticks = (distance / i64::from(MM_PER_TICK)).clamp(1, 120) as u16;
                self.run(who, Move(step), ticks);
            }
            let [px, _, pz] = self.me(who);
            assert!(
                (px - x).abs() <= 40 && (pz - z).abs() <= 40,
                "client {who} stuck at {:?} on the way to {:?}",
                [px, pz],
                [x, z]
            );
        }
    }

    /// Hold a task intent for exactly as long as the task takes.
    pub fn work(&mut self, who: usize, intent: RegionIntent, task: Task) {
        let ticks = self.zone().sim(who).unwrap().task_ticks(who, task).unwrap();
        self.run(who, intent, ticks);
    }

    pub fn approach_resident(&mut self, resident: usize) {
        for _ in 0..200 {
            let [px, _, pz] = self.me(0);
            let [x, _, z] = self.view(0).poses[&Who::Resident(resident as u16)].0;
            let (dx, dz) = (i64::from(x - px), i64::from(z - pz));
            if (dx * dx + dz * dz).isqrt() <= 1_200 {
                break;
            }
            let distance = (dx * dx + dz * dz).isqrt() + 1;
            let step = [(dx * 75 / distance) as i16, 0, (dz * 75 / distance) as i16];
            self.run(0, Move(step), 10);
        }
    }

    /// Stop the simulation, let the wire drain and hand back what everyone holds.
    pub fn settled(&mut self) -> [ZoneView; 2] {
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(true);
        self.pump(4 * SETTLE);
        let views = [self.view(0), self.view(1)];
        self.server
            .world_mut()
            .resource_mut::<ZoneServer>()
            .pause(false);
        views
    }

    /// Replicated bodies a client holds, counting duplicates.
    pub fn bodies(&mut self, who: usize) -> usize {
        let world = self.clients[who].world_mut();
        world.query::<&Who>().iter(world).count()
    }
}
