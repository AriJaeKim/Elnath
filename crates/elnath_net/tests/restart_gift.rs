//! A gift whose reply was lost gives away one item, even if the server restarts
//! before the client repeats it. One test per binary: see `convergence.rs`.
//! `restart_gift_process.rs` does the same to a killed `elnath_server`.
mod common;
#[path = "common/gift.rs"]
mod gift;

use bevy_app::{App, AppExit};
use common::{KEY, SEATS, manual, mark_file, seat_file, token};
use elnath_net::*;
use elnath_sim::{NpcId, RegionIntent::Gift, TICKS_PER_SECOND};
use gift::{beside_a_resident, gifts, items};
use std::{
    fs,
    path::{Path, PathBuf},
};

/// Frames for anything already sent to arrive.
const SETTLE: usize = 12;

/// A paused server for the save at `path`, as `elnath_server --save` builds it.
fn serve(path: &Path) -> App {
    // The seed and seat count are only for a missing save.
    let (atlas, save) = load_zone(path, 42, 7).unwrap();
    let mut app = server(atlas, KEY, SEATS, None);
    enable_zone_saves(&mut app, save);
    let mut app = manual(app);
    app.world_mut().resource_mut::<ZoneServer>().pause(true);
    app
}

struct Net {
    server: App,
    client: App,
    path: PathBuf,
    npc: NpcId,
}

impl Net {
    fn pump(&mut self, frames: usize) {
        for _ in 0..frames {
            self.client.update();
            self.server.update();
        }
    }

    fn zone(&self) -> &ZoneServer {
        self.server.world().resource::<ZoneServer>()
    }

    fn pause(&mut self, paused: bool) {
        let world = self.server.world_mut();
        world.resource_mut::<ZoneServer>().pause(paused);
    }

    fn owner(&mut self) -> OwnerState {
        ZoneView::read(&mut self.client).owner.unwrap()
    }

    /// Items the player still holds, and gifts the resident remembers.
    fn count(&self) -> (usize, u32) {
        let atlas = self.zone().atlas();
        (items(atlas).len(), gifts(atlas))
    }

    /// Run a few ticks and stop again. The gift must still be possible, or a
    /// duplicate would be refused for distance and prove nothing.
    fn run(&mut self) {
        let gift = Gift(self.npc, 0);
        assert_eq!(self.zone().atlas().check(0, gift), Ok(()));
        self.pause(false);
        self.pump(4);
        self.pause(true);
        self.pump(SETTLE);
        assert_eq!(self.zone().atlas().check(0, gift), Ok(()));
        assert_eq!(self.zone().fault(), None);
    }

    /// Submit a gift and stop reading before the reply to it.
    fn give_unseen(&mut self) -> u32 {
        let (left, _) = self.count();
        let seq = submit(&mut self.client, Gift(self.npc, 0), 1).unwrap();
        self.client.update();
        self.pause(false);
        for _ in 0..SETTLE {
            self.server.update();
            if self.count().0 < left {
                break;
            }
        }
        self.pause(true);
        assert_eq!(self.count().0, left - 1);
        assert_ne!(self.owner().seq, seq, "the reply must be unseen");
        seq
    }

    /// End the server with its last save, let `disk` change the files, start
    /// another from them and join it. Returns the seat's number.
    fn restart(&mut self, disk: impl FnOnce(&Path)) -> u32 {
        self.server.world_mut().write_message(AppExit::Success);
        self.server.update();
        disk(&self.path);
        self.server = serve(&self.path);
        leave(&mut self.client);
        for _ in 0..SETTLE {
            self.client.update();
        }
        self.join()
    }

    fn join(&mut self) -> u32 {
        join_local(&mut self.client, &mut self.server, token(1, 4000)).unwrap();
        assert_eq!(resend(&mut self.client), None, "no seat yet");
        for _ in 0..10 * TICKS_PER_SECOND {
            self.pump(1);
            if let Some(owner) = ZoneView::read(&mut self.client).owner {
                assert_eq!((owner.slot, owner.remaining), (0, 0));
                return owner.seq;
            }
        }
        panic!("no seat");
    }

    /// Repeat the latest submission until any second copy would have run.
    fn resend(&mut self, seq: u32) {
        for _ in 0..2 {
            assert_eq!(resend(&mut self.client), Some(seq));
            self.pump(SETTLE);
        }
        self.run();
        let owner = self.owner();
        assert_eq!((owner.seq, owner.remaining), (seq, 0));
        assert_eq!(owner.rejected, None);
    }
}

#[test]
fn a_gift_resent_after_a_server_restart_gives_one_item() {
    let (atlas, npc) = beside_a_resident();
    let dir = std::env::temp_dir().join(format!("elnath-restart-gift-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("zone.save");
    // A save from before seat numbers were kept, or from solo play.
    fs::write(&path, atlas.save().unwrap()).unwrap();
    assert!(!seat_file(&path).exists());
    ZoneSave::import_solo(&path).unwrap();
    let mut net = Net {
        server: serve(&path),
        client: manual(client()),
        path: path.clone(),
        npc,
    };
    assert_eq!(net.join(), 0);
    assert_eq!(net.count(), (5, 0));

    // The server saved the gift. The client only knows that it was sent.
    let first = net.give_unseen();
    // Re-importing a matching atlas must never reset its submission history.
    assert_eq!(
        net.restart(|path| {
            ZoneSave::import_solo(path).unwrap();
        }),
        first,
        "the seat remembers the gift"
    );
    net.resend(first);
    assert_eq!(net.count(), (4, 1));

    // A new gift has the next number and goes through.
    let second = submit(&mut net.client, Gift(npc, 0), 1).unwrap();
    assert_eq!(second, first + 1);
    net.run();
    assert_eq!(net.count(), (3, 2));
    assert_eq!(net.owner().rejected, None);

    // A gift the server accepted but never ran is not in the save, so the
    // restarted server runs the resent one.
    let third = submit(&mut net.client, Gift(npc, 0), 1).unwrap();
    net.pump(SETTLE);
    let owner = net.owner();
    assert_eq!((owner.seq, owner.remaining), (third, 1));
    assert_eq!(net.restart(|_| ()), second);
    assert_eq!(net.count(), (3, 2));
    net.resend(third);
    assert_eq!(net.count(), (2, 3));

    // A crash after the seat numbers were replaced and before the atlas was.
    // The gift is lost with the newer atlas, so the resent one must run.
    assert_eq!(net.restart(|_| ()), third);
    // That crash comes before the mark is raised, so the older mark stays too.
    let older = [path.clone(), mark_file(&path)].map(|file| (fs::read(&file).unwrap(), file));
    let fourth = net.give_unseen();
    assert_eq!(net.count(), (1, 4));
    let seq = net.restart(|path| {
        assert_ne!(fs::read(path).unwrap(), older[0].0);
        for (bytes, file) in &older {
            fs::write(file, bytes).unwrap();
        }
    });
    assert_eq!((seq, net.count()), (third, (2, 3)));
    net.resend(fourth);
    assert_eq!(net.count(), (1, 4));

    // The atlas file itself is what solo play and older servers read.
    let last = net.restart(|path| {
        let solo = load_atlas(Some(path), 42, 7).unwrap();
        assert_eq!(fs::read(path).unwrap(), solo.save().unwrap());
        assert_eq!((items(&solo).len(), gifts(&solo)), (1, 4));
    });
    assert_eq!(last, fourth);

    // A second save can even have identical atlas bytes, peer, slot and local
    // token address. Its fresh history must never receive the first world's gift.
    let other = dir.join("other.save");
    fs::copy(&path, &other).unwrap();
    ZoneSave::import_solo(&other).unwrap();
    leave(&mut net.client);
    net.pump(SETTLE);
    net.server = serve(&other);
    assert_eq!(net.join(), 0);
    assert_eq!(resend(&mut net.client), None);
    net.run();
    assert_eq!(net.owner().seq, 0);
    assert_eq!(net.count(), (1, 4));
    drop(net);
    fs::remove_dir_all(dir).unwrap();
}
